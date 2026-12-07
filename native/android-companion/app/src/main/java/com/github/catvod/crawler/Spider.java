package com.github.catvod.crawler;

import android.content.Context;
import okhttp3.ConnectionPool;
import okhttp3.Dispatcher;
import okhttp3.Dns;
import okhttp3.OkHttpClient;
import java.net.Inet4Address;
import java.net.InetAddress;
import java.net.UnknownHostException;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.TimeUnit;

/**
 * Standard CatVod/TVBox Spider base class provided in host ClassLoader
 * for DEX spiders (including WexGuard / 4K Pan spiders) running inside Android Companion.
 */
public abstract class Spider {
    public String siteKey;
    protected SpiderApi hostApi;
    protected static Context mContext;

    private static final Dns IPV4_FIRST_DNS = new Dns() {
        @Override
        public List<InetAddress> lookup(String hostname) throws UnknownHostException {
            List<InetAddress> all = Dns.SYSTEM.lookup(hostname);
            List<InetAddress> v4 = new ArrayList<>();
            List<InetAddress> other = new ArrayList<>();
            for (InetAddress addr : all) {
                if (addr instanceof Inet4Address) v4.add(addr);
                else other.add(addr);
            }
            v4.addAll(other);
            return v4;
        }
    };

    private static final OkHttpClient SHARED_CLIENT;
    static {
        Dispatcher dispatcher = new Dispatcher();
        dispatcher.setMaxRequests(64);
        dispatcher.setMaxRequestsPerHost(16);
        SHARED_CLIENT = new OkHttpClient.Builder()
            .connectionPool(new ConnectionPool(24, 3, TimeUnit.MINUTES))
            .dispatcher(dispatcher)
            .dns(IPV4_FIRST_DNS)
            .connectTimeout(10, TimeUnit.SECONDS)
            .readTimeout(15, TimeUnit.SECONDS)
            .writeTimeout(15, TimeUnit.SECONDS)
            .build();
    }

    public static Dns safeDns() {
        return IPV4_FIRST_DNS;
    }

    public static OkHttpClient client() {
        return SHARED_CLIENT;
    }

    public void initApi(SpiderApi api) {
        this.hostApi = api;
    }

    public void init(Context context) throws Exception {
        mContext = context;
    }

    public void init(Context context, String extend) throws Exception {
        init(context);
    }

    public String homeContent(boolean filter) throws Exception { return ""; }
    public String homeVideoContent() throws Exception { return ""; }
    public String categoryContent(String tid, String pg, boolean filter, HashMap<String, String> extend) throws Exception { return ""; }
    public String detailContent(List<String> ids) throws Exception { return ""; }
    public String searchContent(String key, boolean quick) throws Exception { return ""; }
    public String searchContent(String key, boolean quick, String pg) throws Exception { return searchContent(key, quick); }
    public String playerContent(String flag, String id, List<String> vipFlags) throws Exception { return ""; }
    public String liveContent(String url) throws Exception { return ""; }
    public boolean manualVideoCheck() throws Exception { return false; }
    public boolean isVideoFormat(String url) throws Exception { return false; }
    public Object[] localProxy(Map<String, String> params) throws Exception { return null; }
    public Object[] proxyLocal(Map<String, String> params) throws Exception { return localProxy(params); }
    public Object[] proxy(Map<String, String> params) throws Exception { return proxyLocal(params); }
    public String action(String action) throws Exception { return ""; }
    public void cancelByTag() { }
    public void destroy() { }
}
