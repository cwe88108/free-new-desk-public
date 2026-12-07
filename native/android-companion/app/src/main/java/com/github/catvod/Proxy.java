package com.github.catvod;

/**
 * CatVod/TVBox Proxy ABI bridge shared between Companion host and loaded DEX spiders.
 */
public final class Proxy {
    private static volatile int port = 0;
    private static volatile String lanHost = "";

    public static void set(int value) {
        if (value >= 0 && value <= 65535) {
            port = value;
        }
    }

    public static void setLanHost(String value) {
        lanHost = value == null ? "" : value.trim();
    }

    public static String getLanHost() {
        return lanHost;
    }

    public static int getPort() {
        return port;
    }

    public static String getUrl() {
        return getUrl(true);
    }

    public static String getUrl(boolean local) {
        int currentPort = port;
        if (currentPort <= 0) {
            throw new IllegalStateException("Source proxy is not active");
        }
        String host = (local || lanHost == null || lanHost.isEmpty()) ? "127.0.0.1" : lanHost;
        return "http://" + host + ":" + currentPort + "/proxy";
    }
}
