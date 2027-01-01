package org.freenewdesk.companion;

import android.content.Context;
import android.os.Build;
import android.os.Process;
import com.github.catvod.Proxy;
import com.github.catvod.crawler.SpiderApi;
import dalvik.system.DexClassLoader;
import org.json.JSONArray;
import org.json.JSONObject;
import java.io.*;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.*;
import java.util.concurrent.ConcurrentHashMap;
import java.util.zip.ZipEntry;
import java.util.zip.ZipInputStream;

/**
 * Loads TVBox/CatVod DEX JARs (including WexGuard protected packages with secondary Init.loader()
 * and QuickJS-backed 4K spiders) on real Android ART via DexClassLoader,
 * invokes Init.init(Context) and Spider lifecycle methods, and bridges Proxy.proxy(Map).
 */
final class SpiderRuntimeBridge {
    private static final String DEFAULT_UA = "okhttp/3.15";
    private static volatile boolean quickJsReady = false;

    private final Context appContext;
    private final File jarCacheDir;
    private final File dexOptDir;
    private final File nativeLibCacheDir;
    private final ConcurrentHashMap<String, LoadedJar> jarMap = new ConcurrentHashMap<>();
    private final ConcurrentHashMap<String, SpiderEntry> spiderMap = new ConcurrentHashMap<>();
    private final ConcurrentHashMap<String, Object> jarLoadLocks = new ConcurrentHashMap<>();
    private final ConcurrentHashMap<String, Object> sourceInitLocks = new ConcurrentHashMap<>();
    private final List<String> recentSourceOrder = Collections.synchronizedList(new ArrayList<>());

    private volatile int proxyPort = 0;
    private volatile String proxyLanHost = "";

    static final class LoadedJar {
        final String key;
        final DexClassLoader primaryLoader;
        volatile ClassLoader spiderLoader;
        final File jarFile;
        LoadedJar(String key, DexClassLoader primaryLoader, ClassLoader spiderLoader, File jarFile) {
            this.key = key;
            this.primaryLoader = primaryLoader;
            this.spiderLoader = spiderLoader != null ? spiderLoader : primaryLoader;
            this.jarFile = jarFile;
        }
    }

    static final class SpiderEntry {
        final String sourceId;
        final LoadedJar jar;
        final String className;
        final Object instance;
        SpiderEntry(String sourceId, LoadedJar jar, String className, Object instance) {
            this.sourceId = sourceId;
            this.jar = jar;
            this.className = className;
            this.instance = instance;
        }
    }

    SpiderRuntimeBridge(Context context) {
        this.appContext = context.getApplicationContext();
        this.jarCacheDir = new File(appContext.getCacheDir(), "fnd-jars");
        this.dexOptDir = new File(appContext.getCodeCacheDir(), "fnd-dex-opt");
        this.nativeLibCacheDir = new File(appContext.getCodeCacheDir(), "fnd-native-libs");
        this.jarCacheDir.mkdirs();
        this.dexOptDir.mkdirs();
        this.nativeLibCacheDir.mkdirs();
        try { System.setProperty("java.net.preferIPv6Addresses", "false"); } catch (Throwable ignored) { }
        ensureQuickJsInitialized();
    }

    private static synchronized void ensureQuickJsInitialized() {
        if (quickJsReady) return;
        try {
            Class<?> qjs = Class.forName("com.whl.quickjs.android.QuickJSLoader");
            Method init = qjs.getMethod("init");
            init.invoke(null);
            quickJsReady = true;
        } catch (Throwable ignored) {
            // Optional when companion runs without QuickJS native library (e.g. host unit test).
        }
    }

    boolean isQuickJsReady() {
        return quickJsReady;
    }

    void setProxyInfo(int port, String lanHost) {
        this.proxyPort = port;
        this.proxyLanHost = lanHost == null ? "" : lanHost.trim();
        Proxy.set(port);
        Proxy.setLanHost(this.proxyLanHost);
        for (LoadedJar jar : jarMap.values()) {
            syncProxyBridge(jar.primaryLoader);
            if (jar.spiderLoader != null && jar.spiderLoader != jar.primaryLoader) {
                syncProxyBridge(jar.spiderLoader);
            }
        }
    }

    int loadedJarCount() { return jarMap.size(); }
    int activeSpiderCount() { return spiderMap.size(); }

    SpiderEntry initSpider(
        String sourceId,
        String jarUrl,
        String jarMd5,
        String jarSha256,
        String className,
        String ext,
        Map<String, String> headers
    ) throws Exception {
        if (sourceId == null || sourceId.isEmpty()) throw new IllegalArgumentException("sourceId required");
        if (jarUrl == null || jarUrl.isEmpty()) throw new IllegalArgumentException("jarUrl required");
        ensureQuickJsInitialized();
        String resolvedClass = normalizeClassName(className);
        LoadedJar jar = getOrLoadJar(jarUrl, jarMd5, jarSha256, headers);
        Object lock = sourceInitLocks.computeIfAbsent(sourceId, k -> new Object());
        synchronized (lock) {
            // Re-check secondary loader in case Init populated it asynchronously.
            ClassLoader latestSecondary = extractSecondaryLoader(jar.primaryLoader);
            if (latestSecondary != null && latestSecondary != jar.spiderLoader) {
                jar.spiderLoader = latestSecondary;
                syncProxyBridge(latestSecondary);
            }
            syncProxyBridge(jar.primaryLoader);
            if (jar.spiderLoader != jar.primaryLoader) {
                syncProxyBridge(jar.spiderLoader);
            }

            Class<?> clazz = loadSpiderClass(jar, resolvedClass);
            Object instance = clazz.getDeclaredConstructor().newInstance();
            injectSiteKeyAndApi(clazz, instance, sourceId);
            invokeSpiderInit(clazz, instance, ext == null ? "" : ext);

            SpiderEntry entry = new SpiderEntry(sourceId, jar, resolvedClass, instance);
            SpiderEntry prev = spiderMap.put(sourceId, entry);
            if (prev != null) destroyInstanceQuietly(prev.instance);
            touchRecentSource(sourceId);
            return entry;
        }
    }

    String home(String sourceId, boolean filter) throws Exception {
        SpiderEntry entry = requireSpider(sourceId);
        touchRecentSource(sourceId);
        String home = invokeString(entry.instance, "homeContent",
            new Class<?>[]{boolean.class}, new Object[]{filter});
        try {
            JSONObject obj = (home == null || home.trim().isEmpty()) ? new JSONObject() : new JSONObject(home);
            JSONArray list = obj.optJSONArray("list");
            if (list == null || list.length() == 0) {
                String rec = invokeStringOptional(entry.instance, "homeVideoContent", new Class<?>[0], new Object[0]);
                if (rec != null && !rec.trim().isEmpty()) {
                    JSONObject recObj = new JSONObject(rec);
                    JSONArray recList = recObj.optJSONArray("list");
                    if (recList != null && recList.length() > 0) {
                        obj.put("list", recList);
                        return rewriteLocalProxyUrls(obj.toString());
                    }
                }
            }
            return rewriteLocalProxyUrls(obj.toString());
        } catch (Exception ignored) {
            return rewriteLocalProxyUrls(home == null ? "{}" : home);
        }
    }

    String category(String sourceId, String tid, String pg, boolean filter, HashMap<String, String> extend) throws Exception {
        SpiderEntry entry = requireSpider(sourceId);
        touchRecentSource(sourceId);
        String out = invokeString(entry.instance, "categoryContent",
            new Class<?>[]{String.class, String.class, boolean.class, HashMap.class},
            new Object[]{tid, pg, filter, extend == null ? new HashMap<>() : extend});
        return rewriteLocalProxyUrls(out == null ? "{}" : out);
    }

    String detail(String sourceId, List<String> ids) throws Exception {
        SpiderEntry entry = requireSpider(sourceId);
        touchRecentSource(sourceId);
        String out = invokeString(entry.instance, "detailContent",
            new Class<?>[]{List.class},
            new Object[]{ids == null ? Collections.emptyList() : ids});
        return rewriteLocalProxyUrls(out == null ? "{}" : out);
    }

    String search(String sourceId, String keyword, boolean quick, String pg) throws Exception {
        SpiderEntry entry = requireSpider(sourceId);
        touchRecentSource(sourceId);
        if (pg != null && !pg.isEmpty()) {
            String paged = invokeStringOptional(entry.instance, "searchContent",
                new Class<?>[]{String.class, boolean.class, String.class},
                new Object[]{keyword, quick, pg});
            if (paged != null) return rewriteLocalProxyUrls(paged);
        }
        String out = invokeString(entry.instance, "searchContent",
            new Class<?>[]{String.class, boolean.class},
            new Object[]{keyword, quick});
        return rewriteLocalProxyUrls(out == null ? "{}" : out);
    }

    String play(String sourceId, String flag, String id, List<String> vipFlags) throws Exception {
        SpiderEntry entry = requireSpider(sourceId);
        touchRecentSource(sourceId);
        String out = invokeString(entry.instance, "playerContent",
            new Class<?>[]{String.class, String.class, List.class},
            new Object[]{flag, id, vipFlags == null ? Collections.emptyList() : vipFlags});
        return out == null ? "{}" : out;
    }

    String action(String sourceId, String actionPayload) throws Exception {
        SpiderEntry entry = requireSpider(sourceId);
        touchRecentSource(sourceId);
        String out = invokeStringOptional(entry.instance, "action",
            new Class<?>[]{String.class},
            new Object[]{actionPayload == null ? "" : actionPayload});
        return rewriteLocalProxyUrls(out == null ? "" : out);
    }

    Object[] invokeProxy(String sourceId, Map<String, String> params) throws Exception {
        List<SpiderEntry> candidates = new ArrayList<>();
        boolean pinnedSource = false;
        if (sourceId != null && !sourceId.isEmpty()) {
            SpiderEntry exact = spiderMap.get(sourceId);
            if (exact != null) {
                candidates.add(exact);
                pinnedSource = true;
            }
        }
        // Only fall back across recent sources when the caller did not pin an active sourceId
        // (e.g. relative URLs emitted by an embedded web config page). This prevents cross-JAR
        // cookie / auth leakage between unrelated sources.
        if (!pinnedSource) {
            List<String> orderSnapshot;
            synchronized (recentSourceOrder) {
                orderSnapshot = new ArrayList<>(recentSourceOrder);
            }
            Collections.reverse(orderSnapshot);
            for (String sid : orderSnapshot) {
                SpiderEntry e = spiderMap.get(sid);
                if (e != null && !candidates.contains(e)) candidates.add(e);
            }
            for (SpiderEntry e : spiderMap.values()) {
                if (!candidates.contains(e)) candidates.add(e);
            }
        }

        Throwable lastError = null;
        Set<ClassLoader> triedProxyLoaders = new HashSet<>();
        for (SpiderEntry entry : candidates) {
            // 1. Try spiderLoader's static com.github.catvod.spider.Proxy.proxy(Map)
            Object[] staticRes = tryStaticProxy(entry.jar.spiderLoader, triedProxyLoaders, params);
            if (staticRes != null) return staticRes;
            // 2. Try primaryLoader's static com.github.catvod.spider.Proxy.proxy(Map)
            staticRes = tryStaticProxy(entry.jar.primaryLoader, triedProxyLoaders, params);
            if (staticRes != null) return staticRes;
            // 3. Try instance proxy methods (proxy / proxyLocal / localProxy)
            try {
                Object[] instRes = tryInstanceProxy(entry.instance, params);
                if (instRes != null) return instRes;
            } catch (Throwable err) {
                lastError = err;
            }
        }

        // Only scan unattached JARs when no sourceId was pinned.
        if (!pinnedSource) {
            for (LoadedJar jar : jarMap.values()) {
                Object[] staticRes = tryStaticProxy(jar.spiderLoader, triedProxyLoaders, params);
                if (staticRes != null) return staticRes;
                staticRes = tryStaticProxy(jar.primaryLoader, triedProxyLoaders, params);
                if (staticRes != null) return staticRes;
            }
        }

        if (lastError != null) {
            throw new IOException("Proxy invocation failed: " + lastError.getMessage(), lastError);
        }
        throw new IOException("No JAR/Spider handled proxy request (do=" + params.getOrDefault("do", "") + ")");
    }

    private static Object[] tryStaticProxy(ClassLoader loader, Set<ClassLoader> tried, Map<String, String> params) {
        if (loader == null || !tried.add(loader)) return null;
        try {
            Class<?> proxyClass = loader.loadClass("com.github.catvod.spider.Proxy");
            Method m = proxyClass.getMethod("proxy", Map.class);
            Object res = m.invoke(null, new HashMap<>(params));
            if (res instanceof Object[] && ((Object[]) res).length >= 3) {
                return (Object[]) res;
            }
        } catch (Throwable ignored) { }
        return null;
    }

    private static Object[] tryInstanceProxy(Object instance, Map<String, String> params) {
        if (instance == null) return null;
        for (String methodName : new String[]{"proxy", "proxyLocal", "localProxy"}) {
            try {
                Method m = instance.getClass().getMethod(methodName, Map.class);
                Object res = m.invoke(instance, new HashMap<>(params));
                if (res instanceof Object[] && ((Object[]) res).length >= 3) {
                    return (Object[]) res;
                }
            } catch (Throwable ignored) { }
        }
        return null;
    }

    void destroySpider(String sourceId) {
        SpiderEntry removed = spiderMap.remove(sourceId);
        recentSourceOrder.remove(sourceId);
        if (removed != null) destroyInstanceQuietly(removed.instance);
    }

    synchronized void clearAll() {
        for (SpiderEntry entry : spiderMap.values()) destroyInstanceQuietly(entry.instance);
        spiderMap.clear();
        recentSourceOrder.clear();
        jarMap.clear();
        deleteTreeQuietly(jarCacheDir, false);
        deleteTreeQuietly(dexOptDir, false);
        deleteTreeQuietly(nativeLibCacheDir, false);
    }

    private void touchRecentSource(String sourceId) {
        synchronized (recentSourceOrder) {
            recentSourceOrder.remove(sourceId);
            recentSourceOrder.add(sourceId);
        }
    }

    private SpiderEntry requireSpider(String sourceId) throws IOException {
        SpiderEntry entry = spiderMap.get(sourceId);
        if (entry == null) throw new IOException("SPIDER_NOT_INITIALIZED: " + sourceId);
        return entry;
    }

    private LoadedJar getOrLoadJar(String jarUrl, String jarMd5, String jarSha256, Map<String, String> headers) throws Exception {
        String normSha = jarSha256 == null ? "" : jarSha256.trim().toLowerCase(Locale.ROOT);
        String key = sha256Hex(jarUrl + "\0" + (jarMd5 == null ? "" : jarMd5.toLowerCase(Locale.ROOT)) + "\0" + normSha);
        LoadedJar existing = jarMap.get(key);
        if (existing != null && existing.jarFile.isFile()) return existing;

        Object jarLock = jarLoadLocks.computeIfAbsent(key, k -> new Object());
        synchronized (jarLock) {
            existing = jarMap.get(key);
            if (existing != null && existing.jarFile.isFile()) return existing;

            File cached = new File(jarCacheDir, key + ".jar");
            if (!cached.isFile() || cached.length() < 22) {
                byte[] raw = downloadBytes(jarUrl, headers);
                if (!normSha.isEmpty()) {
                    String actualSha = sha256HexBytes(raw);
                    if (!actualSha.equalsIgnoreCase(normSha)) {
                        throw new IOException("JAR SHA-256 verification failed: expected " + normSha + ", got " + actualSha);
                    }
                }
                // TVBox configs often leave stale ;md5; values after upstream jar updates;
                // strip wrapper bytes cleanly without hard-failing on stale config MD5 hints.
                byte[] cleanZip = JarArchiveExtractor.extractZipPayload(raw, null);
                File tmp = new File(jarCacheDir, key + ".tmp");
                try (FileOutputStream fos = new FileOutputStream(tmp)) {
                    fos.write(cleanZip);
                    fos.flush();
                }
                if (cached.exists()) {
                    cached.setWritable(true);
                    cached.delete();
                }
                if (!tmp.renameTo(cached)) {
                    throw new IOException("Failed to stage cached JAR file");
                }
            }
            // Extract bundled lib/<abi>/*.so if present inside the JAR so DexClassLoader can load them.
            File extractedNativeDir = extractMatchingNativeLibs(cached, key);
            // Android 14+ (API 34+) requires files passed to DexClassLoader to be read-only.
            cached.setWritable(false);
            File perJarOpt = new File(dexOptDir, key);
            perJarOpt.mkdirs();

            String hostNativeDir = appContext.getApplicationInfo().nativeLibraryDir;
            String libSearchPath = extractedNativeDir != null
                ? extractedNativeDir.getAbsolutePath() + File.pathSeparator + hostNativeDir
                : hostNativeDir;

            DexClassLoader primaryLoader = new DexClassLoader(
                cached.getAbsolutePath(),
                perJarOpt.getAbsolutePath(),
                libSearchPath,
                appContext.getClassLoader()
            );
            syncProxyBridge(primaryLoader);
            invokeJarGlobalInit(primaryLoader);
            ClassLoader secondaryLoader = extractSecondaryLoader(primaryLoader);
            if (secondaryLoader != null && secondaryLoader != primaryLoader) {
                syncProxyBridge(secondaryLoader);
            }
            LoadedJar loaded = new LoadedJar(key, primaryLoader, secondaryLoader, cached);
            jarMap.put(key, loaded);
            return loaded;
        }
    }

    private File extractMatchingNativeLibs(File jarFile, String key) {
        List<String> targetAbis = processAbis();
        if (targetAbis.isEmpty()) return null;
        File outDir = new File(nativeLibCacheDir, key);
        boolean foundAny = false;
        try (ZipInputStream zis = new ZipInputStream(new BufferedInputStream(new FileInputStream(jarFile)))) {
            ZipEntry entry;
            while ((entry = zis.getNextEntry()) != null) {
                String name = entry.getName();
                if (entry.isDirectory() || name == null || !name.startsWith("lib/") || !name.endsWith(".so")) {
                    zis.closeEntry();
                    continue;
                }
                String[] parts = name.split("/");
                if (parts.length != 3) {
                    zis.closeEntry();
                    continue;
                }
                String abi = parts[1];
                String soName = parts[2];
                if (!targetAbis.contains(abi) || !soName.matches("[A-Za-z0-9_.-]+\\.so")) {
                    zis.closeEntry();
                    continue;
                }
                if (!outDir.isDirectory()) outDir.mkdirs();
                File outFile = new File(outDir, soName);
                if (!outFile.isFile() || outFile.length() == 0) {
                    if (outFile.exists()) outFile.setWritable(true);
                    try (FileOutputStream fos = new FileOutputStream(outFile)) {
                        byte[] buf = new byte[16_384];
                        int n;
                        while ((n = zis.read(buf)) >= 0) fos.write(buf, 0, n);
                        fos.flush();
                    }
                    outFile.setReadOnly();
                }
                foundAny = true;
                zis.closeEntry();
            }
        } catch (Throwable ignored) { }
        return foundAny ? outDir : null;
    }

    private static List<String> processAbis() {
        List<String> out = new ArrayList<>();
        boolean is64 = Process.is64Bit();
        for (String abi : Build.SUPPORTED_ABIS) {
            boolean abi64 = "arm64-v8a".equals(abi) || "x86_64".equals(abi);
            if (abi64 == is64) out.add(abi);
        }
        return out;
    }

    private void syncProxyBridge(ClassLoader loader) {
        if (loader == null || proxyPort <= 0) return;
        try {
            Class<?> bridge = loader.loadClass("com.github.catvod.Proxy");
            try {
                bridge.getMethod("set", int.class).invoke(null, proxyPort);
            } catch (Throwable ignored) { }
            if (proxyLanHost != null && !proxyLanHost.isEmpty()) {
                try {
                    bridge.getMethod("setLanHost", String.class).invoke(null, proxyLanHost);
                } catch (Throwable ignored) { }
            }
        } catch (Throwable ignored) { }
    }

    private static ClassLoader extractSecondaryLoader(ClassLoader primaryLoader) {
        if (primaryLoader == null) return null;
        try {
            Class<?> initClass = primaryLoader.loadClass("com.github.catvod.spider.Init");
            if (initClass.getClassLoader() != primaryLoader) return null;
            Method loaderMethod = initClass.getMethod("loader");
            Object result = loaderMethod.invoke(null);
            if (result instanceof ClassLoader) {
                return (ClassLoader) result;
            }
        } catch (Throwable ignored) { }
        return null;
    }

    private static Class<?> loadSpiderClass(LoadedJar jar, String resolvedClass) throws ClassNotFoundException {
        if (jar.spiderLoader != null && jar.spiderLoader != jar.primaryLoader) {
            try {
                return jar.spiderLoader.loadClass(resolvedClass);
            } catch (ClassNotFoundException ignored) { }
        }
        return jar.primaryLoader.loadClass(resolvedClass);
    }

    private void invokeJarGlobalInit(DexClassLoader loader) {
        try {
            Class<?> initClass = loader.loadClass("com.github.catvod.spider.Init");
            try {
                Method m = initClass.getMethod("init", Context.class);
                m.invoke(null, appContext);
                return;
            } catch (NoSuchMethodException ignored) { }
            try {
                Method m = initClass.getMethod("init", Context.class, String.class);
                m.invoke(null, appContext, "");
                return;
            } catch (NoSuchMethodException ignored) { }
            try {
                Method m = initClass.getMethod("init");
                m.invoke(null);
            } catch (NoSuchMethodException ignored) { }
        } catch (Throwable ignored) {
            // Some standalone spiders do not have an Init class.
        }
    }

    private void injectSiteKeyAndApi(Class<?> clazz, Object instance, String sourceId) {
        try {
            Field f = clazz.getField("siteKey");
            f.set(instance, sourceId);
        } catch (Throwable ignored) { }
        try {
            Method m = clazz.getMethod("initApi", SpiderApi.class);
            m.invoke(instance, new SpiderApi(appContext));
        } catch (Throwable ignored) { }
    }

    private void invokeSpiderInit(Class<?> clazz, Object instance, String ext) throws Exception {
        try {
            Method m = clazz.getMethod("init", Context.class, String.class);
            m.invoke(instance, appContext, ext);
            return;
        } catch (NoSuchMethodException ignored) { }
        try {
            Method m = clazz.getMethod("init", Context.class);
            m.invoke(instance, appContext);
            return;
        } catch (NoSuchMethodException ignored) { }
        try {
            Method m = clazz.getMethod("init", String.class);
            m.invoke(instance, ext);
            return;
        } catch (NoSuchMethodException ignored) { }
        try {
            Method m = clazz.getMethod("init");
            m.invoke(instance);
        } catch (NoSuchMethodException ignored) { }
    }

    private String rewriteLocalProxyUrls(String raw) {
        if (raw == null || raw.isEmpty() || proxyPort <= 0) return raw == null ? "" : raw;
        String host = (proxyLanHost != null && !proxyLanHost.isEmpty()) ? proxyLanHost : "127.0.0.1";
        String baseProxy = "http://" + host + ":" + proxyPort + "/proxy";
        String out = raw;
        if (out.contains("proxy://")) {
            out = out.replace("proxy://?", baseProxy + "?").replace("proxy://", baseProxy + "?");
        }
        if (!"127.0.0.1".equals(host)) {
            String loopbackProxy = "http://127.0.0.1:" + proxyPort + "/proxy";
            if (out.contains(loopbackProxy)) {
                out = out.replace(loopbackProxy, baseProxy);
            }
        }
        return out;
    }

    private static String invokeString(Object instance, String name, Class<?>[] types, Object[] args) throws Exception {
        Method m = instance.getClass().getMethod(name, types);
        Object result = m.invoke(instance, args);
        return result == null ? "" : String.valueOf(result);
    }

    private static String invokeStringOptional(Object instance, String name, Class<?>[] types, Object[] args) {
        try {
            Method m = instance.getClass().getMethod(name, types);
            Object result = m.invoke(instance, args);
            return result == null ? "" : String.valueOf(result);
        } catch (Throwable ignored) {
            return null;
        }
    }

    private static void destroyInstanceQuietly(Object instance) {
        try {
            Method m = instance.getClass().getMethod("destroy");
            m.invoke(instance);
        } catch (Throwable ignored) { }
    }

    private static void deleteTreeQuietly(File dir, boolean deleteSelf) {
        if (dir == null || !dir.exists()) return;
        File[] files = dir.listFiles();
        if (files != null) {
            for (File f : files) {
                if (f.isDirectory()) deleteTreeQuietly(f, true);
                else {
                    f.setWritable(true);
                    f.delete();
                }
            }
        }
        if (deleteSelf) {
            dir.setWritable(true);
            dir.delete();
        }
    }

    private static String normalizeClassName(String raw) {
        String s = raw == null ? "" : raw.trim();
        if (s.toLowerCase(Locale.ROOT).startsWith("csp_")) s = s.substring(4);
        if (s.isEmpty()) throw new IllegalArgumentException("Empty spider className");
        return s.contains(".") ? s : "com.github.catvod.spider." + s;
    }

    private static byte[] downloadBytes(String rawUrl, Map<String, String> headers) throws IOException {
        URL current = new URL(rawUrl);
        for (int hops = 0; hops < 6; hops++) {
            String proto = current.getProtocol() == null ? "" : current.getProtocol().toLowerCase(Locale.ROOT);
            if (!"http".equals(proto) && !"https".equals(proto)) {
                throw new IOException("Unsupported JAR URL scheme: " + proto);
            }
            HttpURLConnection conn = (HttpURLConnection) current.openConnection();
            conn.setInstanceFollowRedirects(false);
            conn.setConnectTimeout(15_000);
            conn.setReadTimeout(35_000);
            conn.setRequestProperty("User-Agent", DEFAULT_UA);
            if (headers != null) {
                for (Map.Entry<String, String> e : headers.entrySet()) {
                    if (e.getKey() != null && e.getValue() != null) {
                        conn.setRequestProperty(e.getKey(), e.getValue());
                    }
                }
            }
            try {
                int code = conn.getResponseCode();
                if (code == 301 || code == 302 || code == 303 || code == 307 || code == 308) {
                    String loc = conn.getHeaderField("Location");
                    if (loc == null || loc.trim().isEmpty()) {
                        throw new IOException("JAR redirect missing Location header");
                    }
                    current = new URL(current, loc.trim());
                    continue;
                }
                if (code < 200 || code >= 300) {
                    throw new IOException("JAR download failed: HTTP " + code);
                }
                try (InputStream in = conn.getInputStream(); ByteArrayOutputStream out = new ByteArrayOutputStream()) {
                    byte[] buf = new byte[16_384];
                    int n;
                    int total = 0;
                    while ((n = in.read(buf)) >= 0) {
                        total += n;
                        if (total > 32 * 1024 * 1024) throw new IOException("JAR exceeds 32 MiB limit");
                        out.write(buf, 0, n);
                    }
                    return out.toByteArray();
                }
            } finally {
                conn.disconnect();
            }
        }
        throw new IOException("JAR download exceeded redirect limit");
    }

    private static String sha256HexBytes(byte[] data) throws Exception {
        MessageDigest md = MessageDigest.getInstance("SHA-256");
        byte[] digest = md.digest(data);
        StringBuilder sb = new StringBuilder(digest.length * 2);
        for (byte b : digest) sb.append(String.format("%02x", b & 0xff));
        return sb.toString();
    }

    private static String sha256Hex(String input) throws Exception {
        return sha256HexBytes(input.getBytes(StandardCharsets.UTF_8));
    }
}
