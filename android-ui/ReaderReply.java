package org.mobilerunner.ui;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.nio.ByteBuffer;

/** Leave room for the largest header so each reply needs only one socket write. */
final class ReaderReply extends ByteArrayOutputStream {
    private static final int PREFIX = 1 + 8 + 4 + 4 + 4;
    private static final int INITIAL = 8192;
    private static final int RETAIN = 256 * 1024;
    private boolean cached;
    private long cachedHash;

    ReaderReply() {
        super(INITIAL);
        reset();
    }

    @Override public void reset() {
        cached = false;
        count = PREFIX;
    }

    void writeXml(OutputStream out, boolean matched) throws IOException {
        int start = PREFIX - (matched ? 5 : 4);
        if (matched) buf[start] = 1;
        ByteBuffer.wrap(buf).putInt(PREFIX - 4, count - PREFIX);
        send(out, start);
    }

    // The reader has already captured and hashed every pixel of the current
    // preview, including its native and scaled dimensions. Reuse only the PNG.
    boolean writeCachedPng(OutputStream out, long hash) throws IOException {
        if (!cached || hash != cachedHash) return false;
        send(out, 0);
        return true;
    }

    void writePng(OutputStream out, long hash, int width, int height) throws IOException {
        ByteBuffer.wrap(buf).put((byte) 1).putLong(hash).putInt(width).putInt(height)
                .putInt(count - PREFIX);
        cachedHash = hash;
        cached = true;
        send(out, 0);
    }

    private void send(OutputStream out, int start) throws IOException {
        out.write(buf, start, count - start);
        // A single large hierarchy or full-screen image must not size a
        // long-lived instrumentation process for the rest of the session.
        if (buf.length > RETAIN) {
            buf = new byte[INITIAL];
            reset();
        }
    }
}
