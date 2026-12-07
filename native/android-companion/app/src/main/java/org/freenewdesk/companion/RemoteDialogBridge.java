package org.freenewdesk.companion;

import android.app.Activity;
import android.app.Dialog;
import android.content.Context;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.drawable.BitmapDrawable;
import android.graphics.drawable.Drawable;
import android.os.Handler;
import android.os.Looper;
import android.text.InputType;
import android.util.Base64;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.widget.AdapterView;
import android.widget.Button;
import android.widget.CompoundButton;
import android.widget.EditText;
import android.widget.ImageView;
import android.widget.ListView;
import android.widget.TextView;
import org.json.JSONArray;
import org.json.JSONObject;
import java.io.ByteArrayOutputStream;
import java.lang.ref.WeakReference;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;

/**
 * Inspects and remotely drives Android AlertDialogs / Dialogs created by Spider config centers
 * (such as TVBox config-center spiders) so Windows desktop users can view menus, enter Cookies/Tokens,
 * toggle switches, and press buttons without touching the TV box or scanning QR codes.
 */
final class RemoteDialogBridge {
    private final Context appContext;
    private final Handler mainHandler = new Handler(Looper.getMainLooper());
    private final Map<String, WeakReference<View>> nodeRefs = new HashMap<>();
    private final AtomicInteger nodeSeq = new AtomicInteger(0);

    RemoteDialogBridge(Context context) {
        this.appContext = context.getApplicationContext();
    }

    /**
     * Ensures MainActivity is alive and resumed in foreground so Spider calls to Init.getActivity()
     * succeed when creating an AlertDialog. Returns true if a live Activity is ready to host dialogs.
     */
    boolean ensureActivityReady() {
        if (MainActivity.isActivityResumed()) {
            return true;
        }
        try {
            Intent intent = new Intent(appContext, MainActivity.class);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_REORDER_TO_FRONT);
            appContext.startActivity(intent);
        } catch (Throwable ignored) {
            return MainActivity.getActiveActivity() != null;
        }
        long deadline = System.currentTimeMillis() + 1_800L;
        while (System.currentTimeMillis() < deadline) {
            if (MainActivity.isActivityResumed()) {
                // Allow ActivityThread.performResumeActivity() to finish clearing
                // ActivityClientRecord.paused so Init.getActivity() reflection finds it.
                sleepQuietly(320);
                return true;
            }
            try { Thread.sleep(60); } catch (InterruptedException ignored) { break; }
        }
        return MainActivity.getActiveActivity() != null;
    }

    JSONObject snapshot() {
        return runOnMainSync(() -> captureSnapshotLocked(), 3_000L, emptySnapshot());
    }

    JSONObject waitForDialogSnapshot(long maxWaitMs) {
        long deadline = System.currentTimeMillis() + Math.max(200L, maxWaitMs);
        sleepQuietly(280);
        JSONObject snap = snapshot();
        while (!snap.optBoolean("open", false) && System.currentTimeMillis() < deadline) {
            sleepQuietly(180);
            snap = snapshot();
        }
        return snap;
    }

    JSONObject clickNode(String nodeId) {
        if (nodeId == null || nodeId.isEmpty()) return snapshot();
        final String beforeSig = snapshotSignature(snapshot());
        runOnMainSync(() -> {
            View target = resolveNode(nodeId);
            if (target != null && target.isAttachedToWindow()) {
                triggerClick(target);
            }
            return Boolean.TRUE;
        }, 3_000L, Boolean.FALSE);
        // Clicking a menu item (e.g. 扫码登录) often dismisses the current dialog first,
        // performs an async network request to obtain a QR login token, and then opens a second dialog.
        // Wait up to 2.8s for a new/updated dialog to appear before concluding it closed.
        sleepQuietly(320);
        JSONObject snap = snapshot();
        if (!snap.optBoolean("open", false)) {
            long deadline = System.currentTimeMillis() + 2_600L;
            while (!snap.optBoolean("open", false) && System.currentTimeMillis() < deadline) {
                sleepQuietly(180);
                snap = snapshot();
            }
        } else if (beforeSig.equals(snapshotSignature(snap))) {
            long deadline = System.currentTimeMillis() + 1_200L;
            while (snap.optBoolean("open", false) && beforeSig.equals(snapshotSignature(snap)) && System.currentTimeMillis() < deadline) {
                sleepQuietly(180);
                snap = snapshot();
            }
        }
        return snap;
    }

    private static String snapshotSignature(JSONObject snap) {
        if (snap == null) return "";
        return snap.optBoolean("open", false) + "|"
            + snap.optString("title", "") + "|"
            + snap.optString("subtitle", "") + "|"
            + (snap.optJSONArray("texts") != null ? snap.optJSONArray("texts").toString() : "") + "|"
            + (snap.optJSONArray("items") != null ? snap.optJSONArray("items").length() : 0) + "|"
            + (snap.optJSONArray("inputs") != null ? snap.optJSONArray("inputs").length() : 0) + "|"
            + (snap.optJSONArray("images") != null ? snap.optJSONArray("images").length() : 0);
    }

    JSONObject submit(Map<String, String> inputValues, String clickNodeId) {
        runOnMainSync(() -> {
            if (inputValues != null) {
                for (Map.Entry<String, String> entry : inputValues.entrySet()) {
                    View view = resolveNode(entry.getKey());
                    if (view instanceof EditText && view.isAttachedToWindow()) {
                        EditText edit = (EditText) view;
                        String val = entry.getValue() == null ? "" : entry.getValue();
                        edit.setText(val);
                        try { edit.setSelection(val.length()); } catch (Throwable ignored) { }
                    }
                }
            }
            if (clickNodeId != null && !clickNodeId.isEmpty()) {
                View target = resolveNode(clickNodeId);
                if (target != null && target.isAttachedToWindow()) {
                    triggerClick(target);
                }
            }
            return Boolean.TRUE;
        }, 3_000L, Boolean.FALSE);
        sleepQuietly(400);
        return snapshot();
    }

    JSONObject dismissTopDialog() {
        runOnMainSync(() -> {
            View top = findTopDialogRoot();
            if (top == null) return Boolean.FALSE;
            // 1. Try clicking the standard negative/cancel button first
            View cancelBtn = top.findViewById(android.R.id.button2);
            if (cancelBtn != null && cancelBtn.getVisibility() == View.VISIBLE && cancelBtn.isEnabled()) {
                cancelBtn.performClick();
                return Boolean.TRUE;
            }
            // 2. Try dispatching BACK key to the dialog root
            try {
                KeyEvent down = new KeyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_BACK);
                KeyEvent up = new KeyEvent(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_BACK);
                top.dispatchKeyEvent(down);
                top.dispatchKeyEvent(up);
            } catch (Throwable ignored) { }
            // 3. Try calling Dialog.dismiss() via PhoneWindow callback
            try {
                Field winField = top.getClass().getDeclaredField("mWindow");
                winField.setAccessible(true);
                Object phoneWin = winField.get(top);
                if (phoneWin != null) {
                    Method getCb = phoneWin.getClass().getMethod("getCallback");
                    Object cb = getCb.invoke(phoneWin);
                    if (cb instanceof Dialog) {
                        ((Dialog) cb).dismiss();
                    }
                }
            } catch (Throwable ignored) { }
            return Boolean.TRUE;
        }, 3_000L, Boolean.FALSE);
        sleepQuietly(220);
        return snapshot();
    }

    private View resolveNode(String nodeId) {
        synchronized (nodeRefs) {
            WeakReference<View> ref = nodeRefs.get(nodeId);
            return ref != null ? ref.get() : null;
        }
    }

    private String registerNode(View view) {
        String id = "n" + nodeSeq.incrementAndGet();
        synchronized (nodeRefs) {
            nodeRefs.put(id, new WeakReference<>(view));
        }
        return id;
    }

    private static void triggerClick(View view) {
        try {
            if (view instanceof CompoundButton) {
                view.performClick();
                return;
            }
            View parent = view.getParent() instanceof View ? (View) view.getParent() : null;
            if (parent instanceof AdapterView<?>) {
                AdapterView<?> av = (AdapterView<?>) parent;
                int pos = av.getPositionForView(view);
                if (pos >= 0) {
                    long id = av.getItemIdAtPosition(pos);
                    if (av.performItemClick(view, pos, id)) return;
                }
            }
            view.performClick();
        } catch (Throwable ignored) { }
    }

    private JSONObject captureSnapshotLocked() {
        View top = findTopDialogRoot();
        if (top == null) {
            synchronized (nodeRefs) { nodeRefs.clear(); }
            return emptySnapshot();
        }
        synchronized (nodeRefs) { nodeRefs.clear(); }
        nodeSeq.set(0);

        List<String> headerTexts = new ArrayList<>();
        List<String> plainTexts = new ArrayList<>();
        JSONArray items = new JSONArray();
        JSONArray inputs = new JSONArray();
        JSONArray toggles = new JSONArray();
        JSONArray buttons = new JSONArray();
        JSONArray images = new JSONArray();
        Set<View> consumed = new HashSet<>();

        // Collect standard AlertDialog buttons first so they are cleanly separated
        int[] stdButtons = new int[]{android.R.id.button1, android.R.id.button2, android.R.id.button3};
        String[] stdRoles = new String[]{"positive", "negative", "neutral"};
        for (int i = 0; i < stdButtons.length; i++) {
            View v = top.findViewById(stdButtons[i]);
            if (v instanceof Button && v.getVisibility() == View.VISIBLE) {
                String label = cleanText(((Button) v).getText());
                if (!label.isEmpty()) {
                    consumed.add(v);
                    String nid = registerNode(v);
                    try {
                        buttons.put(new JSONObject()
                            .put("nodeId", nid)
                            .put("text", label)
                            .put("role", stdRoles[i])
                            .put("enabled", v.isEnabled()));
                    } catch (Exception ignored) { }
                }
            }
        }

        // Standard alertTitle if present
        int titleId = appContext.getResources().getIdentifier("alertTitle", "id", "android");
        if (titleId != 0) {
            View tv = top.findViewById(titleId);
            if (tv instanceof TextView && tv.getVisibility() == View.VISIBLE) {
                String t = cleanText(((TextView) tv).getText());
                if (!t.isEmpty()) {
                    headerTexts.add(t);
                    consumed.add(tv);
                }
            }
        }

        walkView(top, consumed, headerTexts, plainTexts, items, inputs, toggles, buttons, images);

        String title = !headerTexts.isEmpty() ? headerTexts.get(0) : (!plainTexts.isEmpty() ? plainTexts.remove(0) : "配置窗口");
        String subtitle = headerTexts.size() > 1 ? headerTexts.get(1) : "";
        if (subtitle.isEmpty() && !plainTexts.isEmpty() && plainTexts.get(0).length() <= 60) {
            subtitle = plainTexts.remove(0);
        }

        JSONObject out = new JSONObject();
        try {
            out.put("open", true);
            out.put("title", title);
            if (!subtitle.isEmpty()) out.put("subtitle", subtitle);
            JSONArray textArr = new JSONArray();
            for (int i = 2; i < headerTexts.size(); i++) textArr.put(headerTexts.get(i));
            for (String line : plainTexts) textArr.put(line);
            out.put("texts", textArr);
            out.put("items", items);
            out.put("inputs", inputs);
            out.put("toggles", toggles);
            out.put("buttons", buttons);
            if (images.length() > 0) out.put("images", images);
        } catch (Exception ignored) { }
        return out;
    }

    private void walkView(
        View view,
        Set<View> consumed,
        List<String> headerTexts,
        List<String> plainTexts,
        JSONArray items,
        JSONArray inputs,
        JSONArray toggles,
        JSONArray buttons,
        JSONArray images
    ) {
        if (view == null || consumed.contains(view) || view.getVisibility() != View.VISIBLE) return;

        if (view instanceof EditText) {
            EditText edit = (EditText) view;
            consumed.add(view);
            String nid = registerNode(view);
            int inputType = edit.getInputType();
            boolean multiline = (inputType & InputType.TYPE_TEXT_FLAG_MULTI_LINE) != 0 || edit.getMaxLines() > 1;
            int cls = inputType & InputType.TYPE_MASK_CLASS;
            int var = inputType & InputType.TYPE_MASK_VARIATION;
            boolean password = (cls == InputType.TYPE_CLASS_TEXT && (var == InputType.TYPE_TEXT_VARIATION_PASSWORD || var == InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD || var == InputType.TYPE_TEXT_VARIATION_WEB_PASSWORD));
            try {
                inputs.put(new JSONObject()
                    .put("nodeId", nid)
                    .put("hint", cleanText(edit.getHint()))
                    .put("text", edit.getText() == null ? "" : edit.getText().toString())
                    .put("multiline", multiline)
                    .put("password", password));
            } catch (Exception ignored) { }
            return;
        }

        if (view instanceof CompoundButton) {
            CompoundButton cb = (CompoundButton) view;
            consumed.add(view);
            String nid = registerNode(view);
            String label = cleanText(cb.getText());
            if (label.isEmpty() && cb.getContentDescription() != null) label = cleanText(cb.getContentDescription());
            try {
                toggles.put(new JSONObject()
                    .put("nodeId", nid)
                    .put("label", label.isEmpty() ? "开关项" : label)
                    .put("checked", cb.isChecked())
                    .put("enabled", cb.isEnabled()));
            } catch (Exception ignored) { }
            return;
        }

        if (view instanceof Button) {
            Button btn = (Button) view;
            String label = cleanText(btn.getText());
            if (!label.isEmpty()) {
                consumed.add(view);
                String nid = registerNode(view);
                try {
                    buttons.put(new JSONObject()
                        .put("nodeId", nid)
                        .put("text", label)
                        .put("role", "normal")
                        .put("enabled", btn.isEnabled()));
                } catch (Exception ignored) { }
            }
            return;
        }

        if (view instanceof ListView) {
            ListView lv = (ListView) view;
            consumed.add(view);
            for (int i = 0; i < lv.getChildCount(); i++) {
                View row = lv.getChildAt(i);
                if (row == null || row.getVisibility() != View.VISIBLE) continue;
                List<String> rowTexts = collectSubTexts(row);
                if (!rowTexts.isEmpty()) {
                    markSubtreeConsumed(row, consumed);
                    String nid = registerNode(row);
                    putMenuItem(items, nid, rowTexts, row.isEnabled());
                }
            }
            return;
        }

        // Clickable composite row (e.g. FishConfig menu cards: LinearLayout clickable=true with TextViews inside)
        if (view instanceof ViewGroup && view.isClickable() && !containsEditableOrButton((ViewGroup) view)) {
            List<String> rowTexts = collectSubTexts(view);
            if (!rowTexts.isEmpty()) {
                markSubtreeConsumed(view, consumed);
                String nid = registerNode(view);
                putMenuItem(items, nid, rowTexts, view.isEnabled());
                return;
            }
        }

        if (view instanceof TextView) {
            TextView tv = (TextView) view;
            String t = cleanText(tv.getText());
            if (!t.isEmpty() && !"›".equals(t) && !">".equals(t)) {
                consumed.add(view);
                if (tv.isClickable()) {
                    String nid = registerNode(view);
                    putMenuItem(items, nid, java.util.Collections.singletonList(t), tv.isEnabled());
                } else {
                    plainTexts.add(t);
                }
            }
            return;
        }

        if (view instanceof ImageView && images.length() < 2) {
            ImageView iv = (ImageView) view;
            String dataUrl = encodeSmallBitmap(iv);
            if (dataUrl != null) {
                consumed.add(view);
                try {
                    images.put(new JSONObject()
                        .put("dataUrl", dataUrl)
                        .put("width", iv.getWidth())
                        .put("height", iv.getHeight()));
                } catch (Exception ignored) { }
            }
            return;
        }

        if (view instanceof ViewGroup) {
            ViewGroup vg = (ViewGroup) view;
            for (int i = 0; i < vg.getChildCount(); i++) {
                walkView(vg.getChildAt(i), consumed, headerTexts, plainTexts, items, inputs, toggles, buttons, images);
            }
        }
    }

    private static void putMenuItem(JSONArray items, String nid, List<String> texts, boolean enabled) {
        List<String> filtered = new ArrayList<>();
        for (String s : texts) {
            if (!s.isEmpty() && !"›".equals(s) && !">".equals(s)) filtered.add(s);
        }
        if (filtered.isEmpty()) return;
        String title = filtered.get(0);
        StringBuilder sub = new StringBuilder();
        for (int i = 1; i < filtered.size(); i++) {
            if (sub.length() > 0) sub.append(" · ");
            sub.append(filtered.get(i));
        }
        try {
            JSONObject obj = new JSONObject()
                .put("nodeId", nid)
                .put("title", title)
                .put("enabled", enabled);
            if (sub.length() > 0) obj.put("subtitle", sub.toString());
            items.put(obj);
        } catch (Exception ignored) { }
    }

    private static boolean containsEditableOrButton(ViewGroup vg) {
        for (int i = 0; i < vg.getChildCount(); i++) {
            View c = vg.getChildAt(i);
            if (c instanceof EditText || c instanceof Button || c instanceof CompoundButton) return true;
            if (c instanceof ViewGroup && containsEditableOrButton((ViewGroup) c)) return true;
        }
        return false;
    }

    private static List<String> collectSubTexts(View root) {
        List<String> out = new ArrayList<>();
        collectSubTextsRec(root, out);
        return out;
    }

    private static void collectSubTextsRec(View v, List<String> out) {
        if (v == null || v.getVisibility() != View.VISIBLE) return;
        if (v instanceof TextView && !(v instanceof EditText)) {
            String t = cleanText(((TextView) v).getText());
            if (!t.isEmpty() && !"›".equals(t) && !">".equals(t)) out.add(t);
            return;
        }
        if (v instanceof ViewGroup) {
            ViewGroup vg = (ViewGroup) v;
            for (int i = 0; i < vg.getChildCount(); i++) collectSubTextsRec(vg.getChildAt(i), out);
        }
    }

    private static void markSubtreeConsumed(View v, Set<View> consumed) {
        consumed.add(v);
        if (v instanceof ViewGroup) {
            ViewGroup vg = (ViewGroup) v;
            for (int i = 0; i < vg.getChildCount(); i++) markSubtreeConsumed(vg.getChildAt(i), consumed);
        }
    }

    private static String encodeSmallBitmap(ImageView iv) {
        try {
            Drawable d = iv.getDrawable();
            if (d == null) return null;
            int w = d instanceof BitmapDrawable && ((BitmapDrawable) d).getBitmap() != null
                ? ((BitmapDrawable) d).getBitmap().getWidth()
                : iv.getWidth();
            int h = d instanceof BitmapDrawable && ((BitmapDrawable) d).getBitmap() != null
                ? ((BitmapDrawable) d).getBitmap().getHeight()
                : iv.getHeight();
            // Skip tiny decorative icons; only capture meaningful graphics (e.g. QR codes >= 96px)
            if (w < 96 || h < 96) return null;
            Bitmap bmp;
            if (d instanceof BitmapDrawable && ((BitmapDrawable) d).getBitmap() != null) {
                bmp = ((BitmapDrawable) d).getBitmap();
            } else {
                int bw = Math.min(w, 320);
                int bh = Math.min(h, 320);
                bmp = Bitmap.createBitmap(bw, bh, Bitmap.Config.ARGB_8888);
                Canvas c = new Canvas(bmp);
                d.setBounds(0, 0, bw, bh);
                d.draw(c);
            }
            if (bmp.getWidth() > 360 || bmp.getHeight() > 360) {
                float scale = Math.min(360f / bmp.getWidth(), 360f / bmp.getHeight());
                bmp = Bitmap.createScaledBitmap(bmp, Math.max(1, Math.round(bmp.getWidth() * scale)), Math.max(1, Math.round(bmp.getHeight() * scale)), false);
            }
            ByteArrayOutputStream baos = new ByteArrayOutputStream();
            bmp.compress(Bitmap.CompressFormat.PNG, 90, baos);
            if (baos.size() > 160 * 1024) return null;
            return "data:image/png;base64," + Base64.encodeToString(baos.toByteArray(), Base64.NO_WRAP);
        } catch (Throwable ignored) {
            return null;
        }
    }

    private View findTopDialogRoot() {
        try {
            Activity active = MainActivity.getActiveActivity();
            View activityDecor = active != null && active.getWindow() != null ? active.getWindow().getDecorView() : null;
            Class<?> wmgClass = Class.forName("android.view.WindowManagerGlobal");
            Method getInst = wmgClass.getMethod("getInstance");
            Object wmg = getInst.invoke(null);
            Field viewsField = wmgClass.getDeclaredField("mViews");
            viewsField.setAccessible(true);
            Object raw = viewsField.get(wmg);
            List<?> views = null;
            if (raw instanceof List<?>) {
                views = (List<?>) raw;
            } else if (raw instanceof View[]) {
                views = java.util.Arrays.asList((View[]) raw);
            }
            if (views == null || views.isEmpty()) return null;
            for (int i = views.size() - 1; i >= 0; i--) {
                Object item = views.get(i);
                if (!(item instanceof View)) continue;
                View v = (View) item;
                if (v == activityDecor) continue;
                if (v.getVisibility() != View.VISIBLE || !v.isAttachedToWindow()) continue;
                // Skip Android Toast windows (non-focusable / transient)
                String clsName = v.getClass().getName();
                if (clsName.contains("Toast")) continue;
                return v;
            }
        } catch (Throwable ignored) { }
        return null;
    }

    private <T> T runOnMainSync(java.util.concurrent.Callable<T> task, long timeoutMs, T fallback) {
        if (Looper.myLooper() == Looper.getMainLooper()) {
            try { return task.call(); } catch (Throwable ignored) { return fallback; }
        }
        CountDownLatch latch = new CountDownLatch(1);
        AtomicReference<T> ref = new AtomicReference<>(fallback);
        mainHandler.post(() -> {
            try { ref.set(task.call()); } catch (Throwable ignored) { } finally { latch.countDown(); }
        });
        try { latch.await(timeoutMs, TimeUnit.MILLISECONDS); } catch (InterruptedException ignored) { }
        return ref.get();
    }

    private static JSONObject emptySnapshot() {
        JSONObject out = new JSONObject();
        try {
            out.put("open", false);
            out.put("title", "");
            out.put("texts", new JSONArray());
            out.put("items", new JSONArray());
            out.put("inputs", new JSONArray());
            out.put("toggles", new JSONArray());
            out.put("buttons", new JSONArray());
        } catch (Exception ignored) { }
        return out;
    }

    private static String cleanText(CharSequence cs) {
        if (cs == null) return "";
        return cs.toString().replace('\u00A0', ' ').trim();
    }

    private static void sleepQuietly(long ms) {
        try { Thread.sleep(ms); } catch (InterruptedException ignored) { }
    }
}
