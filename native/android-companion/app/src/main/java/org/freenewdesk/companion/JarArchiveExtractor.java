package org.freenewdesk.companion;

import java.io.IOException;
import java.security.MessageDigest;
import java.util.Locale;

/**
 * Pure-JVM archive extractor for TVBox/CatVod JAR payloads.
 * Supports standard ZIP/JAR files as well as disguised PNG/JPG wrapper payloads
 * where the real ZIP archive (PK\x03\x04) starts after leading image bytes.
 */
final class JarArchiveExtractor {
    static final int MAX_JAR_BYTES = 64 * 1024 * 1024;

    private JarArchiveExtractor() { }

    static byte[] extractZipPayload(byte[] raw, String expectedMd5) throws IOException {
        if (raw == null || raw.length < 22 || raw.length > MAX_JAR_BYTES) {
            throw new IOException("JAR size out of bounds");
        }
        if (expectedMd5 != null && !expectedMd5.isEmpty()) {
            String actual = md5Hex(raw);
            if (!actual.equalsIgnoreCase(expectedMd5.trim())) {
                throw new IOException("JAR MD5 mismatch: expected " + expectedMd5 + " got " + actual);
            }
        }
        int eocd = findEocdOffset(raw);
        if (eocd < 0) {
            throw new IOException("Invalid JAR: missing ZIP end-of-central-directory");
        }
        int zipStart = findZipStartOffset(raw, eocd);
        if (zipStart < 0) {
            throw new IOException("Invalid JAR: missing ZIP local file header");
        }
        if (zipStart == 0) {
            return raw;
        }
        byte[] stripped = new byte[raw.length - zipStart];
        System.arraycopy(raw, zipStart, stripped, 0, stripped.length);
        return stripped;
    }

    static int findEocdOffset(byte[] data) {
        int min = Math.max(0, data.length - 65557);
        for (int i = data.length - 22; i >= min; i--) {
            if (data[i] == 0x50 && data[i + 1] == 0x4b && data[i + 2] == 0x05 && data[i + 3] == 0x06) {
                return i;
            }
        }
        return -1;
    }

    static int findZipStartOffset(byte[] data, int eocd) {
        if (data.length >= 4 && isLocalHeader(data, 0)) {
            return 0;
        }
        // Compute embedded ZIP base from central directory size and offset if possible.
        if (eocd + 20 <= data.length) {
            int cdSize = readLeInt(data, eocd + 12);
            int cdOffset = readLeInt(data, eocd + 16);
            int expectedCdPos = eocd - cdSize;
            int candidateStart = expectedCdPos - cdOffset;
            if (candidateStart >= 0 && candidateStart + 4 <= eocd && isLocalHeader(data, candidateStart)) {
                return candidateStart;
            }
        }
        // Fallback linear scan for PK\x03\x04 before EOCD.
        int limit = Math.min(eocd - 4, 8 * 1024 * 1024);
        for (int i = 0; i <= limit; i++) {
            if (isLocalHeader(data, i)) {
                return i;
            }
        }
        return -1;
    }

    private static boolean isLocalHeader(byte[] data, int offset) {
        return data[offset] == 0x50 && data[offset + 1] == 0x4b
            && data[offset + 2] == 0x03 && data[offset + 3] == 0x04;
    }

    private static int readLeInt(byte[] data, int offset) {
        return (data[offset] & 0xff)
            | ((data[offset + 1] & 0xff) << 8)
            | ((data[offset + 2] & 0xff) << 16)
            | ((data[offset + 3] & 0xff) << 24);
    }

    static String md5Hex(byte[] data) throws IOException {
        try {
            byte[] digest = MessageDigest.getInstance("MD5").digest(data);
            StringBuilder sb = new StringBuilder(digest.length * 2);
            for (byte b : digest) {
                sb.append(String.format(Locale.ROOT, "%02x", b & 0xff));
            }
            return sb.toString();
        } catch (Exception e) {
            throw new IOException("MD5 unavailable", e);
        }
    }
}
