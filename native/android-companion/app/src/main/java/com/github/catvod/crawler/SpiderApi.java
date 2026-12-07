package com.github.catvod.crawler;

import android.content.Context;
import android.content.pm.ActivityInfo;
import android.content.res.Configuration;
import com.github.catvod.Proxy;
import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.google.gson.JsonPrimitive;
import okhttp3.MediaType;
import okhttp3.OkHttpClient;
import okhttp3.Request;
import okhttp3.RequestBody;
import okhttp3.Response;
import okhttp3.ResponseBody;
import java.net.URLEncoder;
import java.nio.charset.StandardCharsets;
import java.util.Base64;
import java.util.Map;

/**
 * TVBox/CatVod SpiderApi host bridge for Companion ART execution.
 */
public class SpiderApi {
    private final Context context;

    public SpiderApi() {
        this(null);
    }

    public SpiderApi(Context context) {
        this.context = context;
    }

    public String getAddress(boolean local) {
        String host = (local || Proxy.getLanHost() == null || Proxy.getLanHost().isEmpty())
            ? "127.0.0.1"
            : Proxy.getLanHost();
        return "http://" + host + ":" + getPort() + "/";
    }

    public String getPort() {
        int p = Proxy.getPort();
        if (p <= 0) throw new IllegalStateException("Source proxy is not active");
        return String.valueOf(p);
    }

    public void log(String message) {
        SpiderDebug.log(message);
    }

    public int getScreenOrientation() {
        if (context == null || context.getResources() == null || context.getResources().getConfiguration() == null) {
            return ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED;
        }
        int ori = context.getResources().getConfiguration().orientation;
        if (ori == Configuration.ORIENTATION_LANDSCAPE) return ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE;
        if (ori == Configuration.ORIENTATION_PORTRAIT) return ActivityInfo.SCREEN_ORIENTATION_PORTRAIT;
        return ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED;
    }

    public String multiReq(JsonArray array) {
        JsonArray out = new JsonArray();
        if (array == null) return out.toString();
        OkHttpClient client = Spider.client();
        int max = Math.min(array.size(), 16);
        for (int i = 0; i < max; i++) {
            JsonElement el = array.get(i);
            if (el == null || !el.isJsonObject()) {
                out.add(new JsonPrimitive(""));
                continue;
            }
            try {
                JsonObject obj = el.getAsJsonObject();
                String url = optText(obj, "url");
                if (url.isEmpty()) {
                    out.add(new JsonPrimitive(""));
                    continue;
                }
                String method = optText(obj, "method").toUpperCase();
                if (method.isEmpty()) method = "GET";
                Request.Builder rb = new Request.Builder().url(url);
                String contentType = "application/json; charset=utf-8";
                if (obj.has("headers") && obj.get("headers").isJsonObject()) {
                    for (Map.Entry<String, JsonElement> e : obj.getAsJsonObject("headers").entrySet()) {
                        if (e.getValue() != null && !e.getValue().isJsonNull()) {
                            String val = e.getValue().isJsonPrimitive() ? e.getValue().getAsString() : e.getValue().toString();
                            rb.header(e.getKey(), val);
                            if ("content-type".equalsIgnoreCase(e.getKey())) contentType = val;
                        }
                    }
                }
                if ("POST".equals(method)) {
                    JsonElement dataEl = obj.get("data");
                    String postType = optText(obj, "postType");
                    RequestBody body;
                    if ("form".equalsIgnoreCase(postType) && dataEl != null && dataEl.isJsonObject()) {
                        StringBuilder form = new StringBuilder();
                        for (Map.Entry<String, JsonElement> e : dataEl.getAsJsonObject().entrySet()) {
                            if (form.length() > 0) form.append('&');
                            String v = e.getValue() == null || e.getValue().isJsonNull() ? "" : e.getValue().getAsString();
                            form.append(URLEncoder.encode(e.getKey(), "UTF-8")).append('=').append(URLEncoder.encode(v, "UTF-8"));
                        }
                        body = RequestBody.create(MediaType.parse("application/x-www-form-urlencoded; charset=utf-8"), form.toString());
                    } else {
                        String rawBody = dataEl == null || dataEl.isJsonNull()
                            ? ""
                            : (dataEl.isJsonPrimitive() ? dataEl.getAsString() : dataEl.toString());
                        body = RequestBody.create(MediaType.parse(contentType), rawBody);
                    }
                    rb.post(body);
                }
                try (Response resp = client.newCall(rb.build()).execute()) {
                    ResponseBody respBody = resp.body();
                    String text = respBody == null ? "" : respBody.string();
                    String trimmed = text.trim();
                    if (trimmed.startsWith("{") || trimmed.startsWith("[")) {
                        try {
                            out.add(JsonParser.parseString(trimmed));
                        } catch (Throwable ignored) {
                            out.add(new JsonPrimitive(text));
                        }
                    } else {
                        out.add(new JsonPrimitive(text));
                    }
                }
            } catch (Throwable ignored) {
                out.add(new JsonPrimitive(""));
            }
        }
        return out.toString();
    }

    public String webParse(String url, String flag) {
        if (url == null || url.trim().isEmpty()) return "";
        try {
            String encoded = Base64.getUrlEncoder().withoutPadding()
                .encodeToString(url.trim().getBytes(StandardCharsets.UTF_8));
            return "proxy://go=SuperParse&flag=" + URLEncoder.encode(flag == null ? "" : flag, "UTF-8") + "&url=" + encoded;
        } catch (Throwable ignored) {
            return url;
        }
    }

    private static String optText(JsonObject obj, String key) {
        if (obj == null || !obj.has(key) || obj.get(key).isJsonNull()) return "";
        JsonElement el = obj.get(key);
        return el.isJsonPrimitive() ? el.getAsString().trim() : el.toString();
    }
}
