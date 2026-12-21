package org.mobilerunner.ui;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.DataInputStream;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;

// Verify the instrumentation wire format on the host without an emulator.
public final class ReaderReplyTest {
    private static void check(boolean ok) {
        if (!ok) throw new AssertionError("Invalid UI reader reply");
    }

    private static DataInputStream input(ByteArrayOutputStream out) {
        return new DataInputStream(new ByteArrayInputStream(out.toByteArray()));
    }

    private static void checkPayload(DataInputStream in, byte[] payload) throws Exception {
        check(in.readInt() == payload.length);
        byte[] received = new byte[payload.length];
        in.readFully(received);
        check(Arrays.equals(received, payload) && in.read() == -1);
    }

    public static void main(String[] args) throws Exception {
        ReaderReply reply = new ReaderReply();
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        for (boolean wait : new boolean[]{true, false}) {
            byte[] xml = (wait ? "<node text=\"Café 東京\"/>" : "<root/>").getBytes(StandardCharsets.UTF_8);
            reply.reset();
            out.reset();
            reply.write(xml);
            reply.writeXml(out, wait);
            DataInputStream in = input(out);
            if (wait) check(in.readUnsignedByte() == 1);
            checkPayload(in, xml);
        }

        long hash = 0xfeeddccbbade1234L;
        for (int length : new int[]{32768, 512 * 1024, 17}) {
            reply.reset();
            out.reset();
            check(!reply.writeCachedPng(out, hash));
            byte[] png = new byte[length];
            Arrays.fill(png, (byte) 0xf3);
            reply.write(png);
            reply.writePng(out, hash, 1080, 2340);
            DataInputStream in = input(out);
            check(in.readUnsignedByte() == 1 && in.readLong() == hash);
            check(in.readInt() == 1080 && in.readInt() == 2340);
            checkPayload(in, png);
            byte[] original = out.toByteArray();
            out.reset();
            check(!reply.writeCachedPng(out, hash + 1) && out.size() == 0);
            if (length == 512 * 1024) {
                check(!reply.writeCachedPng(out, hash) && out.size() == 0);
            } else {
                check(reply.writeCachedPng(out, hash) && Arrays.equals(original, out.toByteArray()));
            }
        }
    }
}
