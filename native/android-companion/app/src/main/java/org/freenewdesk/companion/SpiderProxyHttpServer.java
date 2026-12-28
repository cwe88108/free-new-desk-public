package org.freenewdesk.companion;

import android.content.Context;
import android.os.Build;
import org.json.JSONArray;
import org.json.JSONObject;
import java.io.*;
import java.net.*;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.*;
import java.util.concurrent.*;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * HTTP/1.1 Companion RPC & Proxy server for Free New Desk desktop.
 * - Authenticated /rpc endpoint (Bearer token) for spider lifecycle & calls.
 * - LAN/loopback-restricted /proxy endpoint supporting GET/HEAD/POST/OPTIONS and CatVod /proxy?do=ck
 *   for plugin web config centers (e.g. Wexconfig) and proxied streams.
 */
final class SpiderProxyHttpServer implements AutoCloseable {
    static final int DEFAULT_PORT = 18765;
    private static final int MAX_BODY_BYTES = 2 * 1024 * 1024;
    private static final int MAX_MANIFEST_REWRITE_BYTES = 2 * 1024 * 1024;
    private static final Pattern EMBEDDED_LOCAL_URL_PATTERN = Pattern.compile(
        "(?i)https?://(?:127\\.0\\.0\\.1|localhost|10\\.0\\.2\\.15|10\\.0\\.2\\.16):(\\d{1,5})(/[^\\s\"'<>\\\\]*)"
    );
    private final String token;
    private final boolean allowLan;
    private final int port;
    private final String lanHost;
    private final SpiderRuntimeBridge bridge;
    private final RemoteDialogBridge dialogBridge;
    private final ServerSocket serverSocket;
    private final ExecutorService workers = new ThreadPoolExecutor(
        16,
        128,
        60L,
        TimeUnit.SECONDS,
        new SynchronousQueue<>(),
        new ThreadPoolExecutor.CallerRunsPolicy()
    );
    private final AtomicInteger requestCount = new AtomicInteger(0);
    private volatile boolean closed = false;
    private volatile String lastStatus = "服务就绪，等待桌面端连接";

    SpiderProxyHttpServer(Context context, String token, boolean allowLan, int port) throws IOException {
        this.token = token;
        this.allowLan = allowLan;
        this.port = port;
        this.lanHost = allowLan ? selectLanIpv4() : "127.0.0.1";
        this.bridge = new SpiderRuntimeBridge(context);
        this.dialogBridge = new RemoteDialogBridge(context);
        this.serverSocket = new ServerSocket();
        this.serverSocket.setReuseAddress(true);
        InetAddress bindAddr = allowLan ? InetAddress.getByName("0.0.0.0") : InetAddress.getByName("127.0.0.1");
        this.serverSocket.bind(new InetSocketAddress(bindAddr, port), 64);
        this.bridge.setProxyInfo(this.serverSocket.getLocalPort(), this.lanHost);
    }

    int getRequestCount() { return requestCount.get(); }
    int getLoadedJarCount() { return bridge.loadedJarCount(); }
    int getActiveSpiderCount() { return bridge.activeSpiderCount(); }
    String getLastStatus() { return lastStatus; }
    boolean isAllowLan() { return allowLan; }
    int getPort() { return port; }
    String getLanHost() { return lanHost; }
    void clearCache() { bridge.clearAll(); lastStatus = "已清空 JAR 与 Spider 缓存"; }

    void start() {
        Thread acceptThread = new Thread(() -> {
            while (!closed) {
                try {
                    Socket socket = serverSocket.accept();
                    socket.setSoTimeout(60_000);
                    workers.execute(() -> handleClient(socket));
                } catch (IOException e) {
                    if (!closed) lastStatus = "监听异常: " + e.getMessage();
                }
            }
        }, "fnd-companion-accept");
        acceptThread.setDaemon(true);
        acceptThread.start();
    }

    private void handleClient(Socket socket) {
        try (socket) {
            InputStream in = socket.getInputStream();
            ByteArrayOutputStream headerBuf = new ByteArrayOutputStream();
            int state = 0;
            while (state < 4) {
                int c = in.read();
                if (c < 0 || headerBuf.size() >= 16_384) return;
                headerBuf.write(c);
                state = (c == (state % 2 == 0 ? '\r' : '\n')) ? state + 1 : (c == '\r' ? 1 : 0);
            }
            String[] lines = headerBuf.toString(StandardCharsets.US_ASCII.name()).split("\r\n");
            if (lines.length == 0) return;
            String[] reqLine = lines[0].split(" ");
            if (reqLine.length < 3) return;
            String method = reqLine[0].toUpperCase(Locale.ROOT);
            String fullPath = reqLine[1];
            Map<String, String> headers = new HashMap<>();
            for (int i = 1; i < lines.length; i++) {
                int idx = lines[i].indexOf(':');
                if (idx > 0) {
                    headers.put(lines[i].substring(0, idx).trim().toLowerCase(Locale.ROOT),
                        lines[i].substring(idx + 1).trim());
                }
            }

            String pathOnly = fullPath;
            String query = "";
            int qIdx = fullPath.indexOf('?');
            if (qIdx >= 0) {
                pathOnly = fullPath.substring(0, qIdx);
                query = fullPath.substring(qIdx + 1);
            }

            if ("GET".equals(method) && "/health".equals(pathOnly)) {
                sendJson(socket, 200, new JSONObject()
                    .put("ok", true)
                    .put("protocol", 2)
                    .put("nowEpochMs", System.currentTimeMillis()));
                return;
            }

            if ("/proxy".equals(pathOnly) || pathOnly.startsWith("/proxy/")) {
                Map<String, String> params = parseQuery(query);
                String authHeader = headers.get("authorization");
                String queryToken = params.remove("_fnd_token");
                boolean okAuth = constantEquals("Bearer " + token, authHeader)
                    || constantEquals(token, queryToken)
                    || isPrivateOrLoopback(socket.getInetAddress());
                if (!okAuth) {
                    sendJson(socket, 401, new JSONObject().put("error", "unauthorized"));
                    return;
                }
                if ("OPTIONS".equals(method)) {
                    String cors = "HTTP/1.1 204 No Content\r\n"
                        + "Access-Control-Allow-Origin: *\r\n"
                        + "Access-Control-Allow-Methods: GET, HEAD, POST, OPTIONS\r\n"
                        + "Access-Control-Allow-Headers: *\r\n"
                        + "Content-Length: 0\r\n"
                        + "Connection: close\r\n\r\n";
                    OutputStream out = socket.getOutputStream();
                    out.write(cors.getBytes(StandardCharsets.US_ASCII));
                    out.flush();
                    return;
                }
                // CatVod standard local proxy port health probe (/proxy?do=ck -> "ok")
                if (("GET".equals(method) || "HEAD".equals(method)) && "ck".equals(params.get("do"))) {
                    OutputStream out = socket.getOutputStream();
                    String head = "HTTP/1.1 200 OK\r\n"
                        + "Content-Type: text/plain; charset=utf-8\r\n"
                        + "Content-Length: 2\r\n"
                        + "Access-Control-Allow-Origin: *\r\n"
                        + "Cache-Control: no-store\r\n"
                        + "Connection: close\r\n\r\n";
                    out.write(head.getBytes(StandardCharsets.US_ASCII));
                    if (!"HEAD".equals(method)) out.write("ok".getBytes(StandardCharsets.US_ASCII));
                    out.flush();
                    return;
                }
                // Forward selected request headers and POST body for plugin config pages
                for (String key : new String[]{"range", "user-agent", "referer", "origin", "accept", "cookie", "authorization", "content-type"}) {
                    String val = headers.get(key);
                    if (val != null && !val.isEmpty()) params.putIfAbsent(key, val);
                }
                params.put("method", method);
                if ("POST".equals(method)) {
                    int contentLength = parseContentLength(headers.get("content-length"));
                    if (contentLength < 0 || contentLength > MAX_BODY_BYTES) {
                        sendJson(socket, 400, new JSONObject().put("error", "invalid-content-length"));
                        return;
                    }
                    if (contentLength > 0) {
                        byte[] bodyBytes = new byte[contentLength];
                        new DataInputStream(in).readFully(bodyBytes);
                        String bodyText = new String(bodyBytes, StandardCharsets.UTF_8);
                        params.put("post", bodyText);
                        params.put("body", bodyText);
                        String ct = headers.getOrDefault("content-type", "");
                        if (ct.toLowerCase(Locale.ROOT).contains("application/x-www-form-urlencoded")) {
                            for (Map.Entry<String, String> e : parseQuery(bodyText).entrySet()) {
                                params.putIfAbsent(e.getKey(), e.getValue());
                            }
                        }
                    }
                }
                serveProxy(socket, method, params, headers);
                return;
            }

            if (("GET".equals(method) || "HEAD".equals(method)) && ("/local-forward".equals(pathOnly) || pathOnly.startsWith("/local-forward/"))) {
                Map<String, String> params = parseQuery(query);
                String authHeader = headers.get("authorization");
                String queryToken = params.remove("_fnd_token");
                boolean okAuth = constantEquals("Bearer " + token, authHeader) || constantEquals(token, queryToken);
                if (!okAuth) {
                    sendJson(socket, 401, new JSONObject().put("error", "unauthorized"));
                    return;
                }
                serveLocalForward(socket, method, params, headers);
                return;
            }

            if (!constantEquals("Bearer " + token, headers.get("authorization"))) {
                sendJson(socket, 401, new JSONObject().put("error", "unauthorized"));
                return;
            }

            if (!"POST".equals(method) || !"/rpc".equals(pathOnly)) {
                sendJson(socket, 404, new JSONObject().put("error", "not-found"));
                return;
            }

            int contentLength = parseContentLength(headers.get("content-length"));
            if (contentLength < 2 || contentLength > MAX_BODY_BYTES) {
                sendJson(socket, 400, new JSONObject().put("error", "invalid-content-length"));
                return;
            }
            byte[] body = new byte[contentLength];
            new DataInputStream(in).readFully(body);
            requestCount.incrementAndGet();
            try {
                JSONObject req = new JSONObject(new String(body, StandardCharsets.UTF_8));
                JSONObject res = dispatchRpc(req);
                sendJson(socket, 200, res);
            } catch (Throwable err) {
                Throwable cause = err.getCause() != null ? err.getCause() : err;
                String msg = cause.getClass().getSimpleName() + ": " + (cause.getMessage() == null ? "execution error" : cause.getMessage());
                lastStatus = "调用错误: " + msg;
                sendJson(socket, 200, new JSONObject().put("ok", false).put("error", msg));
            }
        } catch (Throwable ignored) { }
    }

    private JSONObject dispatchRpc(JSONObject req) throws Exception {
        String rpcMethod = req.getString("method");
        switch (rpcMethod) {
            case "capabilities":
                return new JSONObject()
                    .put("ok", true)
                    .put("protocol", 2)
                    .put("runtime", "android-art")
                    .put("apiLevel", Build.VERSION.SDK_INT)
                    .put("device", Build.MANUFACTURER + " " + Build.MODEL)
                    .put("abis", new JSONArray(Arrays.asList(Build.SUPPORTED_ABIS)))
                    .put("externalCode", true)
                    .put("webview", true)
                    .put("jni", true)
                    .put("quickjs", bridge.isQuickJsReady())
                    .put("lanHost", lanHost)
                    .put("proxyPort", serverSocket.getLocalPort())
                    .put("nowEpochMs", System.currentTimeMillis())
                    .put("loadedJars", bridge.loadedJarCount())
                    .put("activeSpiders", bridge.activeSpiderCount());

            case "spider/init": {
                String sourceId = req.getString("sourceId");
                String jarUrl = req.getString("jarUrl");
                String jarMd5 = req.optString("jarMd5", "");
                String className = req.getString("className");
                String ext = req.optString("ext", "");
                Map<String, String> hdrs = jsonToStringMap(req.optJSONObject("headers"));
                lastStatus = "初始化爬虫: " + className;
                bridge.initSpider(sourceId, jarUrl, jarMd5, className, ext, hdrs);
                lastStatus = "就绪: " + className + " (已加载 " + bridge.loadedJarCount() + " JAR)";
                return new JSONObject().put("ok", true).put("sourceId", sourceId);
            }

            case "spider/home": {
                String sourceId = req.getString("sourceId");
                boolean filter = req.optBoolean("filter", true);
                String raw = bridge.home(sourceId, filter);
                return new JSONObject().put("ok", true).put("data", raw);
            }

            case "spider/category": {
                String sourceId = req.getString("sourceId");
                String tid = req.optString("tid", "");
                String pg = req.optString("pg", "1");
                boolean filter = req.optBoolean("filter", true);
                HashMap<String, String> extend = new HashMap<>(jsonToStringMap(req.optJSONObject("extend")));
                String raw = bridge.category(sourceId, tid, pg, filter, extend);
                return new JSONObject().put("ok", true).put("data", raw);
            }

            case "spider/detail": {
                String sourceId = req.getString("sourceId");
                JSONArray arr = req.optJSONArray("ids");
                List<String> ids = new ArrayList<>();
                if (arr != null) {
                    for (int i = 0; i < arr.length(); i++) ids.add(arr.optString(i, ""));
                }
                String raw = bridge.detail(sourceId, ids);
                return new JSONObject().put("ok", true).put("data", raw);
            }

            case "spider/search": {
                String sourceId = req.getString("sourceId");
                String keyword = req.optString("keyword", "");
                boolean quick = req.optBoolean("quick", false);
                String pg = req.optString("pg", "1");
                String raw = bridge.search(sourceId, keyword, quick, pg);
                return new JSONObject().put("ok", true).put("data", raw);
            }

            case "spider/play": {
                String sourceId = req.getString("sourceId");
                String flag = req.optString("flag", "");
                String id = req.optString("id", "");
                JSONArray arr = req.optJSONArray("vipFlags");
                List<String> vipFlags = new ArrayList<>();
                if (arr != null) {
                    for (int i = 0; i < arr.length(); i++) vipFlags.add(arr.optString(i, ""));
                }
                String raw = bridge.play(sourceId, flag, id, vipFlags);
                return new JSONObject().put("ok", true).put("data", raw);
            }

            case "spider/action": {
                String sourceId = req.getString("sourceId");
                String actionPayload = req.optString("action", "");
                boolean wasResumed = MainActivity.isActivityResumed();
                boolean activityReady = dialogBridge.ensureActivityReady();
                String raw = bridge.action(sourceId, actionPayload);
                JSONObject out = new JSONObject().put("ok", true).put("data", raw).put("activityReady", activityReady);
                if (raw == null || raw.trim().isEmpty()) {
                    JSONObject dialog = dialogBridge.waitForDialogSnapshot(wasResumed ? 1_400L : 900L);
                    if ((dialog == null || !dialog.optBoolean("open", false)) && !wasResumed && activityReady) {
                        // Retry once after cold foreground wake in case Activity window attached slightly later.
                        raw = bridge.action(sourceId, actionPayload);
                        out.put("data", raw);
                        if (raw == null || raw.trim().isEmpty()) {
                            dialog = dialogBridge.waitForDialogSnapshot(1_100L);
                        }
                    }
                    if (dialog != null && dialog.optBoolean("open", false)) {
                        out.put("dialog", dialog);
                    } else if (!activityReady) {
                        out.put("needsForeground", true);
                    }
                }
                return out;
            }

            case "dialog/snapshot": {
                return new JSONObject().put("ok", true).put("dialog", dialogBridge.snapshot());
            }

            case "dialog/click": {
                String nodeId = req.optString("nodeId", "");
                return new JSONObject().put("ok", true).put("dialog", dialogBridge.clickNode(nodeId));
            }

            case "dialog/submit": {
                Map<String, String> inputs = jsonToStringMap(req.optJSONObject("inputs"));
                String clickNodeId = req.optString("clickNodeId", "");
                return new JSONObject().put("ok", true).put("dialog", dialogBridge.submit(inputs, clickNodeId));
            }

            case "dialog/dismiss": {
                return new JSONObject().put("ok", true).put("dialog", dialogBridge.dismissTopDialog());
            }

            case "spider/destroy": {
                bridge.destroySpider(req.optString("sourceId", ""));
                return new JSONObject().put("ok", true);
            }

            case "spider/clearCache": {
                bridge.clearAll();
                return new JSONObject().put("ok", true);
            }

            default:
                return new JSONObject().put("ok", false).put("error", "unknown method: " + rpcMethod);
        }
    }

    private void serveProxy(Socket socket, String method, Map<String, String> params, Map<String, String> reqHeaders) throws IOException {
        String sourceId = params.remove("_fnd_source");
        String publicOrigin = resolvePublicOrigin(reqHeaders);
        try {
            Object[] res = bridge.invokeProxy(sourceId, params);
            int status = res.length > 0 && res[0] instanceof Number ? ((Number) res[0]).intValue() : 200;
            String mime = res.length > 1 && res[1] != null ? String.valueOf(res[1]) : "text/html; charset=utf-8";
            if (mime.trim().isEmpty()) mime = "text/html; charset=utf-8";
            Object bodyObj = res.length > 2 ? res[2] : null;
            OutputStream out = socket.getOutputStream();
            StringBuilder hdr = new StringBuilder();
            hdr.append("HTTP/1.1 ").append(status).append(" ").append(httpReasonPhrase(status)).append("\r\n");
            hdr.append("Content-Type: ").append(mime).append("\r\n");
            hdr.append("Access-Control-Allow-Origin: *\r\n");
            hdr.append("Cache-Control: no-store\r\n");
            hdr.append("Connection: close\r\n");
            if (res.length > 3 && res[3] instanceof Map) {
                for (Object entryObj : ((Map<?, ?>) res[3]).entrySet()) {
                    Map.Entry<?, ?> e = (Map.Entry<?, ?>) entryObj;
                    if (e.getKey() != null && e.getValue() != null) {
                        String k = String.valueOf(e.getKey()).replaceAll("[\\r\\n]", "");
                        String v = String.valueOf(e.getValue()).replaceAll("[\\r\\n]", "");
                        if (k.equalsIgnoreCase("location")) {
                            v = rewriteRedirectLocation(v, 0, publicOrigin);
                        }
                        if (!k.equalsIgnoreCase("content-length")
                            && !k.equalsIgnoreCase("transfer-encoding")
                            && !k.equalsIgnoreCase("connection")
                            && !k.equalsIgnoreCase("access-control-allow-origin")) {
                            hdr.append(k).append(": ").append(v).append("\r\n");
                        }
                    }
                }
            }
            if ("HEAD".equals(method) || status == 204 || status == 304) {
                hdr.append("Content-Length: 0\r\n\r\n");
                out.write(hdr.toString().getBytes(StandardCharsets.US_ASCII));
                out.flush();
                if (bodyObj instanceof InputStream) {
                    try { ((InputStream) bodyObj).close(); } catch (Exception ignored) { }
                }
            } else if (bodyObj instanceof byte[]) {
                byte[] bytes = maybeRewriteManifestBytes((byte[]) bodyObj, mime, publicOrigin);
                hdr.append("Content-Length: ").append(bytes.length).append("\r\n\r\n");
                out.write(hdr.toString().getBytes(StandardCharsets.US_ASCII));
                out.write(bytes);
                out.flush();
            } else if (bodyObj instanceof String) {
                byte[] bytes = maybeRewriteManifestBytes(((String) bodyObj).getBytes(StandardCharsets.UTF_8), mime, publicOrigin);
                hdr.append("Content-Length: ").append(bytes.length).append("\r\n\r\n");
                out.write(hdr.toString().getBytes(StandardCharsets.US_ASCII));
                out.write(bytes);
                out.flush();
            } else if (bodyObj instanceof InputStream) {
                if (isLikelyManifestMime(mime)) {
                    byte[] buffered = readUpToLimit((InputStream) bodyObj, MAX_MANIFEST_REWRITE_BYTES);
                    if (buffered != null) {
                        byte[] rewritten = maybeRewriteManifestBytes(buffered, mime, publicOrigin);
                        hdr.append("Content-Length: ").append(rewritten.length).append("\r\n\r\n");
                        out.write(hdr.toString().getBytes(StandardCharsets.US_ASCII));
                        out.write(rewritten);
                        out.flush();
                        return;
                    }
                }
                hdr.append("\r\n");
                out.write(hdr.toString().getBytes(StandardCharsets.US_ASCII));
                try (InputStream is = (InputStream) bodyObj) {
                    byte[] buf = new byte[16_384];
                    int n;
                    while ((n = is.read(buf)) >= 0) {
                        out.write(buf, 0, n);
                    }
                }
                out.flush();
            } else {
                hdr.append("Content-Length: 0\r\n\r\n");
                out.write(hdr.toString().getBytes(StandardCharsets.US_ASCII));
                out.flush();
            }
        } catch (Throwable err) {
            try {
                sendJson(socket, 502, new JSONObject().put("error", err.getMessage() == null ? "proxy-failed" : err.getMessage()));
            } catch (Exception ignored) { }
        }
    }

    private void serveLocalForward(Socket socket, String method, Map<String, String> params, Map<String, String> reqHeaders) throws IOException {
        int targetPort;
        try {
            targetPort = Integer.parseInt(params.getOrDefault("_fnd_port", "0"));
        } catch (NumberFormatException e) {
            targetPort = 0;
        }
        String targetPath = params.getOrDefault("_fnd_path", "/");
        if (targetPort < 1 || targetPort > 65535 || targetPort == this.port || !targetPath.startsWith("/")) {
            try { sendJson(socket, 400, new JSONObject().put("error", "invalid-local-forward-target")); } catch (Exception ignored) { }
            return;
        }
        String publicOrigin = resolvePublicOrigin(reqHeaders);
        HttpURLConnection conn = null;
        try {
            URL targetUrl = new URL("http://127.0.0.1:" + targetPort + targetPath);
            conn = (HttpURLConnection) targetUrl.openConnection();
            conn.setRequestMethod(method);
            // Do not rely on HttpURLConnection auto-redirect (it silently refuses HTTP -> HTTPS
            // redirects and drops Location). Pass 3xx + rewritten Location straight to the player.
            conn.setInstanceFollowRedirects(false);
            conn.setConnectTimeout(10_000);
            conn.setReadTimeout(60_000);
            for (String h : new String[]{"range", "if-range", "user-agent", "referer", "origin", "accept", "accept-language", "cookie", "authorization"}) {
                String v = reqHeaders.get(h);
                if (v != null && !v.isEmpty()) conn.setRequestProperty(h, v);
            }
            int code = conn.getResponseCode();
            String reason = httpReasonPhrase(code);
            InputStream bodyIn = (code >= 200 && code < 400) ? conn.getInputStream() : conn.getErrorStream();
            OutputStream out = socket.getOutputStream();
            StringBuilder hdr = new StringBuilder();
            hdr.append("HTTP/1.1 ").append(code).append(" ").append(reason).append("\r\n");
            String ct = conn.getContentType();
            String effectiveCt = ct != null ? ct : "application/octet-stream";
            hdr.append("Content-Type: ").append(effectiveCt).append("\r\n");
            String rawLoc = conn.getHeaderField("Location");
            if (rawLoc != null && !rawLoc.trim().isEmpty()) {
                String fixedLoc = rewriteRedirectLocation(rawLoc.trim(), targetPort, publicOrigin);
                hdr.append("Location: ").append(fixedLoc.replaceAll("[\\r\\n]", "")).append("\r\n");
            }
            for (String rh : new String[]{"Content-Range", "Accept-Ranges", "ETag", "Last-Modified", "Content-Disposition", "Cache-Control"}) {
                String rv = conn.getHeaderField(rh);
                if (rv != null && !rv.isEmpty()) {
                    hdr.append(rh).append(": ").append(rv.replaceAll("[\\r\\n]", "")).append("\r\n");
                }
            }
            long len = conn.getContentLengthLong();
            boolean shouldTryRewriteManifest =
                code == 200
                && !"HEAD".equals(method)
                && bodyIn != null
                && isLikelyManifestMime(effectiveCt)
                && (len < 0 || len <= MAX_MANIFEST_REWRITE_BYTES);
            if (shouldTryRewriteManifest) {
                byte[] buffered = readUpToLimit(bodyIn, MAX_MANIFEST_REWRITE_BYTES);
                if (buffered != null) {
                    byte[] rewritten = maybeRewriteManifestBytes(buffered, effectiveCt, publicOrigin);
                    hdr.append("Content-Length: ").append(rewritten.length).append("\r\n");
                    hdr.append("Connection: close\r\n\r\n");
                    out.write(hdr.toString().getBytes(StandardCharsets.US_ASCII));
                    out.write(rewritten);
                    out.flush();
                    return;
                }
            }
            if (len >= 0) hdr.append("Content-Length: ").append(len).append("\r\n");
            hdr.append("Connection: close\r\n\r\n");
            out.write(hdr.toString().getBytes(StandardCharsets.US_ASCII));
            if (bodyIn != null && !"HEAD".equals(method)) {
                try (InputStream is = bodyIn) {
                    byte[] buf = new byte[16_384];
                    int n;
                    while ((n = is.read(buf)) >= 0) out.write(buf, 0, n);
                }
            }
            out.flush();
        } catch (Throwable err) {
            try { sendJson(socket, 502, new JSONObject().put("error", err.getMessage() == null ? "local-forward-failed" : err.getMessage())); } catch (Exception ignored) { }
        } finally {
            if (conn != null) conn.disconnect();
        }
    }

    private String resolvePublicOrigin(Map<String, String> reqHeaders) {
        if (reqHeaders != null) {
            String hostHdr = reqHeaders.get("host");
            if (hostHdr != null) {
                String trimmed = hostHdr.trim();
                if (!trimmed.isEmpty() && trimmed.matches("[A-Za-z0-9.\\-:\\[\\]]+")) {
                    return "http://" + trimmed;
                }
            }
        }
        String host = (lanHost != null && !lanHost.isEmpty()) ? lanHost : "127.0.0.1";
        return "http://" + host + ":" + this.port;
    }

    private String rewriteRedirectLocation(String rawLocation, int currentTargetPort, String publicOrigin) {
        if (rawLocation == null || rawLocation.isEmpty()) return "";
        if (rawLocation.startsWith("/") && !rawLocation.startsWith("//")) {
            if (currentTargetPort > 0 && currentTargetPort != this.port) {
                return buildLocalForwardUrl(publicOrigin, currentTargetPort, rawLocation, false);
            }
            return rawLocation;
        }
        Matcher m = EMBEDDED_LOCAL_URL_PATTERN.matcher(rawLocation);
        if (m.matches()) {
            return rewriteMatchedLocalUrl(m.group(1), m.group(2), publicOrigin, false);
        }
        return rawLocation;
    }

    private byte[] maybeRewriteManifestBytes(byte[] rawBytes, String mime, String publicOrigin) {
        if (rawBytes == null || rawBytes.length == 0 || rawBytes.length > MAX_MANIFEST_REWRITE_BYTES) {
            return rawBytes == null ? new byte[0] : rawBytes;
        }
        boolean mimeHint = isLikelyManifestMime(mime);
        boolean headHint = looksLikeManifestHead(rawBytes);
        if (!mimeHint && !headHint) return rawBytes;
        String text = new String(rawBytes, StandardCharsets.UTF_8);
        if (!text.contains("127.0.0.1:") && !text.contains("localhost:") && !text.contains("10.0.2.15:") && !text.contains("10.0.2.16:")) {
            return rawBytes;
        }
        String lowerMime = mime == null ? "" : mime.toLowerCase(Locale.ROOT);
        String trimmedStart = text.trim();
        boolean isXml = lowerMime.contains("xml") || lowerMime.contains("dash") || lowerMime.contains("mpd")
            || trimmedStart.startsWith("<?xml") || trimmedStart.startsWith("<MPD");
        Matcher m = EMBEDDED_LOCAL_URL_PATTERN.matcher(text);
        StringBuffer sb = new StringBuffer(text.length() + 256);
        boolean changed = false;
        while (m.find()) {
            String portStr = m.group(1);
            String pathQ = m.group(2);
            String replacement = rewriteMatchedLocalUrl(portStr, pathQ, publicOrigin, isXml);
            if (!replacement.equals(m.group(0))) {
                changed = true;
            }
            m.appendReplacement(sb, Matcher.quoteReplacement(replacement));
        }
        if (!changed) return rawBytes;
        m.appendTail(sb);
        return sb.toString().getBytes(StandardCharsets.UTF_8);
    }

    private String rewriteMatchedLocalUrl(String portStr, String rawPathQ, String publicOrigin, boolean isXml) {
        int p;
        try {
            p = Integer.parseInt(portStr);
        } catch (NumberFormatException e) {
            return "http://127.0.0.1:" + portStr + rawPathQ;
        }
        if (p < 1 || p > 65535) {
            return "http://127.0.0.1:" + portStr + rawPathQ;
        }
        String decodedPathQ = isXml ? rawPathQ.replace("&amp;", "&") : rawPathQ;
        if (p == this.port) {
            String rebuilt = publicOrigin + decodedPathQ;
            if ((decodedPathQ.startsWith("/proxy") || decodedPathQ.startsWith("/local-forward"))
                && !decodedPathQ.contains("_fnd_token=")) {
                String sep = decodedPathQ.contains("?") ? "&" : "?";
                rebuilt = rebuilt + sep + "_fnd_token=" + urlEncodeUtf8(token);
            }
            return isXml ? rebuilt.replace("&", "&amp;") : rebuilt;
        }
        return buildLocalForwardUrl(publicOrigin, p, decodedPathQ, isXml);
    }

    private String buildLocalForwardUrl(String publicOrigin, int targetPort, String targetPathAndQuery, boolean isXml) {
        String sep = isXml ? "&amp;" : "&";
        return publicOrigin
            + "/local-forward?_fnd_port=" + targetPort
            + sep + "_fnd_path=" + urlEncodeUtf8(targetPathAndQuery)
            + sep + "_fnd_token=" + urlEncodeUtf8(token);
    }

    private static boolean isLikelyManifestMime(String mime) {
        if (mime == null) return false;
        String lower = mime.toLowerCase(Locale.ROOT);
        return lower.contains("dash+xml")
            || lower.contains("mpegurl")
            || lower.contains("m3u8")
            || lower.contains("xml")
            || lower.contains("mpd");
    }

    private static boolean looksLikeManifestHead(byte[] bytes) {
        int n = Math.min(bytes.length, 64);
        String head = new String(bytes, 0, n, StandardCharsets.UTF_8).trim();
        return head.startsWith("#EXTM3U") || head.startsWith("<?xml") || head.startsWith("<MPD");
    }

    private static byte[] readUpToLimit(InputStream in, int maxBytes) throws IOException {
        try (InputStream is = in; ByteArrayOutputStream baos = new ByteArrayOutputStream()) {
            byte[] buf = new byte[16_384];
            int total = 0;
            int n;
            while ((n = is.read(buf)) >= 0) {
                total += n;
                if (total > maxBytes) return null;
                baos.write(buf, 0, n);
            }
            return baos.toByteArray();
        }
    }

    private static String urlEncodeUtf8(String value) {
        try {
            return URLEncoder.encode(value == null ? "" : value, "UTF-8").replace("+", "%20");
        } catch (UnsupportedEncodingException e) {
            return value == null ? "" : value;
        }
    }

    private static String httpReasonPhrase(int code) {
        switch (code) {
            case 200: return "OK";
            case 204: return "No Content";
            case 206: return "Partial Content";
            case 301: return "Moved Permanently";
            case 302: return "Found";
            case 303: return "See Other";
            case 304: return "Not Modified";
            case 307: return "Temporary Redirect";
            case 308: return "Permanent Redirect";
            case 400: return "Bad Request";
            case 401: return "Unauthorized";
            case 403: return "Forbidden";
            case 404: return "Not Found";
            case 502: return "Bad Gateway";
            default: return "OK";
        }
    }

    private static boolean isPrivateOrLoopback(InetAddress addr) {
        if (addr == null) return false;
        return addr.isLoopbackAddress() || addr.isSiteLocalAddress() || addr.isLinkLocalAddress();
    }

    private static String selectLanIpv4() {
        String fallback = "";
        try {
            Enumeration<NetworkInterface> ifaces = NetworkInterface.getNetworkInterfaces();
            while (ifaces != null && ifaces.hasMoreElements()) {
                NetworkInterface iface = ifaces.nextElement();
                if (!iface.isUp() || iface.isLoopback() || iface.isVirtual()) continue;
                String name = iface.getName() == null ? "" : iface.getName().toLowerCase(Locale.ROOT);
                if (name.startsWith("tun") || name.startsWith("tap") || name.startsWith("rmnet") || name.startsWith("dummy")) continue;
                Enumeration<InetAddress> addrs = iface.getInetAddresses();
                while (addrs.hasMoreElements()) {
                    InetAddress addr = addrs.nextElement();
                    if (!(addr instanceof Inet4Address) || addr.isLoopbackAddress() || addr.isLinkLocalAddress()) continue;
                    String host = addr.getHostAddress();
                    if (host == null || host.isEmpty()) continue;
                    if (addr.isSiteLocalAddress() && (name.startsWith("wlan") || name.startsWith("eth") || name.startsWith("en"))) {
                        return host;
                    }
                    if (fallback.isEmpty() && addr.isSiteLocalAddress()) fallback = host;
                }
            }
        } catch (Throwable ignored) { }
        return fallback.isEmpty() ? "127.0.0.1" : fallback;
    }

    private static int parseContentLength(String raw) {
        if (raw == null || raw.trim().isEmpty()) return 0;
        try {
            return Integer.parseInt(raw.trim());
        } catch (NumberFormatException e) {
            return -1;
        }
    }

    private static Map<String, String> parseQuery(String query) {
        Map<String, String> map = new HashMap<>();
        if (query == null || query.isEmpty()) return map;
        for (String pair : query.split("&")) {
            int idx = pair.indexOf('=');
            try {
                if (idx >= 0) {
                    map.put(URLDecoder.decode(pair.substring(0, idx), "UTF-8"),
                        URLDecoder.decode(pair.substring(idx + 1), "UTF-8"));
                } else if (!pair.isEmpty()) {
                    map.put(URLDecoder.decode(pair, "UTF-8"), "");
                }
            } catch (Exception ignored) { }
        }
        return map;
    }

    private static Map<String, String> jsonToStringMap(JSONObject obj) {
        Map<String, String> map = new HashMap<>();
        if (obj == null) return map;
        Iterator<String> keys = obj.keys();
        while (keys.hasNext()) {
            String k = keys.next();
            Object v = obj.opt(k);
            if (v != null && v != JSONObject.NULL) map.put(k, String.valueOf(v));
        }
        return map;
    }

    private static void sendJson(Socket socket, int status, JSONObject payload) throws IOException {
        byte[] bytes = payload.toString().getBytes(StandardCharsets.UTF_8);
        OutputStream out = socket.getOutputStream();
        String hdr = "HTTP/1.1 " + status + " OK\r\n"
            + "Content-Type: application/json; charset=utf-8\r\n"
            + "Content-Length: " + bytes.length + "\r\n"
            + "Cache-Control: no-store\r\n"
            + "Connection: close\r\n\r\n";
        out.write(hdr.getBytes(StandardCharsets.US_ASCII));
        out.write(bytes);
        out.flush();
    }

    private static boolean constantEquals(String expected, String actual) {
        if (expected == null || actual == null) return false;
        return MessageDigest.isEqual(expected.getBytes(StandardCharsets.UTF_8), actual.getBytes(StandardCharsets.UTF_8));
    }

    @Override public void close() {
        if (closed) return;
        closed = true;
        try { serverSocket.close(); } catch (IOException ignored) { }
        workers.shutdownNow();
        bridge.clearAll();
    }
}
