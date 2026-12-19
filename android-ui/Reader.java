package org.mobilerunner.ui;

import android.accessibilityservice.AccessibilityServiceInfo;
import android.app.Instrumentation;
import android.app.UiAutomation;
import android.content.Context;
import android.graphics.Point;
import android.graphics.Rect;
import android.net.LocalServerSocket;
import android.net.LocalSocket;
import android.os.Build;
import android.os.Bundle;
import android.os.SystemClock;
import android.util.Log;
import android.util.Xml;
import android.view.Display;
import android.view.InputDevice;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.WindowManager;
import android.view.accessibility.AccessibilityNodeInfo;
import android.view.accessibility.AccessibilityWindowInfo;
import java.io.ByteArrayOutputStream;
import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.TimeoutException;
import org.xmlpull.v1.XmlSerializer;

/** Disposable emulator reader. Touch/key/text injection requires a separate host opt-in. */
@SuppressWarnings("deprecation")
public final class Reader extends Instrumentation {
    private String socketName;
    private boolean fastPoll;
    private boolean allowTap;
    private WindowManager windowManager;
    private final Point screen = new Point();
    private final Rect bounds = new Rect();
    private final StringBuilder boundsText = new StringBuilder(32);
    private final ByteArrayOutputStream xmlOut = new ByteArrayOutputStream(8192);
    private int nodes;
    private int characters;

    @Override public void onCreate(Bundle args) {
        socketName = args.getString("socket");
        // Only advertise immediate reads when we can invalidate the accessibility cache.
        String protocol = args.getString("protocol");
        allowTap = Build.VERSION.SDK_INT >= 35 && ("2tap".equals(protocol) || "3tap".equals(protocol));
        fastPoll = allowTap || (Build.VERSION.SDK_INT >= 35 && "2".equals(protocol));
        start();
    }

    @Override public void onStart() {
        int status = 1;
        String stage = "serve";
        try {
            stage = serve();
            status = 0;
        } catch (IOException | RuntimeException e) {
            // Do not write UI data to Android's logs.
        } finally {
            Bundle result = new Bundle();
            if (status != 0 || !"done".equals(stage)) {
                result.putString("stage", stage);
            }
            finish(status, result);
        }
    }

    private String serve() throws IOException {
        if (socketName == null || !socketName.matches("mr-ui-[0-9a-f]{32}")) return "socket";
        UiAutomation ui;
        try {
            ui = getUiAutomation(UiAutomation.FLAG_DONT_SUPPRESS_ACCESSIBILITY_SERVICES);
        } catch (RuntimeException e) {
            return "automation";
        }
        if (ui == null) return "automation";
        AccessibilityServiceInfo info = ui.getServiceInfo();
        if (info == null) return "automation";
        info.flags |= AccessibilityServiceInfo.FLAG_REPORT_VIEW_IDS
                | AccessibilityServiceInfo.FLAG_INCLUDE_NOT_IMPORTANT_VIEWS;
        if (allowTap) info.flags |= AccessibilityServiceInfo.FLAG_RETRIEVE_INTERACTIVE_WINDOWS;
        ui.setServiceInfo(info);
        windowManager = (WindowManager) getTargetContext().getSystemService(Context.WINDOW_SERVICE);
        // ADB connects to an abstract Unix socket. Never listen on a TCP port.
        try (LocalServerSocket listener = new LocalServerSocket(socketName);
             LocalSocket client = listener.accept()) {
            int uid = client.getPeerCredentials().getUid();
            if (uid != 2000 && uid != 0) return "peer"; // shell or adbd on debug images
            DataInputStream in = new DataInputStream(client.getInputStream());
            DataOutputStream out = new DataOutputStream(client.getOutputStream());
            out.writeBytes(allowTap ? "MUT3" : fastPoll ? "MUI2" : "MUI1");
            out.flush();
            while (true) {
                int command = in.read();
                if (allowTap && command == 3) {
                    // Read the entire request before injecting either half of the gesture.
                    boolean ok = tap(ui, in.readInt(), in.readInt());
                    out.writeByte(ok ? 1 : 0);
                    out.flush();
                    if (!ok) return "done";
                    continue;
                }
                if (allowTap && command == 4) {
                    boolean ok = swipe(ui, in.readInt(), in.readInt(), in.readInt(), in.readInt(), in.readInt());
                    out.writeByte(ok ? 1 : 0);
                    out.flush();
                    if (!ok) return "done";
                    continue;
                }
                if (allowTap && command == 5) {
                    boolean ok = pressKey(ui, in.readInt());
                    out.writeByte(ok ? 1 : 0);
                    out.flush();
                    if (!ok) return "done";
                    continue;
                }
                if (allowTap && command == 6) {
                    int len = in.readInt();
                    if (len < 0 || len > 4096) return "done";
                    byte[] raw = new byte[len];
                    in.readFully(raw);
                    boolean ok = typeText(ui, new String(raw, StandardCharsets.UTF_8));
                    out.writeByte(ok ? 1 : 0);
                    out.flush();
                    continue;
                }
                if (command != 1 && !(fastPoll && command == 2)) return "done";
                byte[] xml = snapshot(ui, command == 1);
                out.writeInt(xml.length);
                out.write(xml);
                out.flush();
            }
        }
    }

    private boolean inject(UiAutomation ui, long start, int action, int x, int y) {
        MotionEvent event = MotionEvent.obtain(start, SystemClock.uptimeMillis(), action, x, y, 0);
        try {
            event.setSource(InputDevice.SOURCE_TOUCHSCREEN);
            return ui.injectInputEvent(event, true);
        } finally {
            event.recycle();
        }
    }

    private boolean tap(UiAutomation ui, int x, int y) {
        windowManager.getDefaultDisplay().getRealSize(screen);
        if (x < 0 || y < 0 || x >= screen.x || y >= screen.y) return false;
        long start = SystemClock.uptimeMillis();
        boolean released = false;
        try {
            if (!inject(ui, start, MotionEvent.ACTION_DOWN, x, y)) return false;
            SystemClock.sleep(17);
            released = inject(ui, start, MotionEvent.ACTION_UP, x, y);
            return released;
        } finally {
            if (!released) inject(ui, start, MotionEvent.ACTION_CANCEL, x, y);
        }
    }

    private boolean swipe(UiAutomation ui, int x1, int y1, int x2, int y2, int durationMs) {
        windowManager.getDefaultDisplay().getRealSize(screen);
        if (x1 < 0 || y1 < 0 || x1 >= screen.x || y1 >= screen.y) return false;
        if (x2 < 0 || y2 < 0 || x2 >= screen.x || y2 >= screen.y) return false;
        int ms = Math.max(16, Math.min(durationMs, 10000));
        int steps = Math.max(2, Math.min(ms / 16, 120));
        long start = SystemClock.uptimeMillis();
        boolean released = false;
        try {
            if (!inject(ui, start, MotionEvent.ACTION_DOWN, x1, y1)) return false;
            for (int i = 1; i < steps; i++) {
                long target = start + ((long) ms * i) / steps;
                long wait = target - SystemClock.uptimeMillis();
                if (wait > 0) SystemClock.sleep(wait);
                int px = x1 + ((x2 - x1) * i) / steps;
                int py = y1 + ((y2 - y1) * i) / steps;
                if (!inject(ui, start, MotionEvent.ACTION_MOVE, px, py)) return false;
            }
            long endWait = (start + ms) - SystemClock.uptimeMillis();
            if (endWait > 0) SystemClock.sleep(endWait);
            released = inject(ui, start, MotionEvent.ACTION_UP, x2, y2);
            return released;
        } finally {
            if (!released) inject(ui, start, MotionEvent.ACTION_CANCEL, x2, y2);
        }
    }

    private boolean pressKey(UiAutomation ui, int keyCode) {
        if (keyCode <= 0) return false;
        long now = SystemClock.uptimeMillis();
        KeyEvent down = new KeyEvent(now, now, KeyEvent.ACTION_DOWN, keyCode, 0, 0,
                KeyCharacterMap.VIRTUAL_KEYBOARD, 0, 0, InputDevice.SOURCE_KEYBOARD);
        KeyEvent up = new KeyEvent(now, now + 10, KeyEvent.ACTION_UP, keyCode, 0, 0,
                KeyCharacterMap.VIRTUAL_KEYBOARD, 0, 0, InputDevice.SOURCE_KEYBOARD);
        return ui.injectInputEvent(down, true) && ui.injectInputEvent(up, true);
    }

    private boolean typeText(UiAutomation ui, String text) {
        if (text.isEmpty()) return true;
        KeyCharacterMap map = KeyCharacterMap.load(KeyCharacterMap.VIRTUAL_KEYBOARD);
        KeyEvent[] events = map.getEvents(text.toCharArray());
        if (events == null || events.length == 0) return false;
        for (KeyEvent event : events) {
            if (!ui.injectInputEvent(event, true)) return false;
        }
        return true;
    }

    private AccessibilityNodeInfo activeRoot(UiAutomation ui) {
        long start = SystemClock.uptimeMillis();
        AccessibilityNodeInfo root = ui.getRootInActiveWindow();
        if (root == null && allowTap) {
            Log.w("MobileRunnerUI", "No active root after " + (SystemClock.uptimeMillis() - start) + " ms");
        }
        return root;
    }

    private AccessibilityNodeInfo focusedRoot(UiAutomation ui) {
        // Never substitute a background app, a keyboard or a different display.
        java.util.List<AccessibilityWindowInfo> windows = ui.getWindows();
        try {
            for (AccessibilityWindowInfo window : windows) {
                if (window.isActive() && window.isFocused()
                        && window.getDisplayId() == Display.DEFAULT_DISPLAY
                        && window.getType() == AccessibilityWindowInfo.TYPE_APPLICATION) {
                    return window.getRoot();
                }
            }
            return null;
        } finally {
            for (AccessibilityWindowInfo window : windows) window.recycle();
        }
    }

    private byte[] snapshot(UiAutomation ui, boolean settle) throws IOException {
        if (settle) {
            try {
                ui.waitForIdle(90, 400);
            } catch (TimeoutException busyAnimation) {
                // Animated views may never settle. The caller waits for the requested label.
            }
        }
        if (Build.VERSION.SDK_INT >= 35 && !ui.clearCache() && !settle) {
            return snapshot(ui, true);
        }
        AccessibilityNodeInfo root = activeRoot(ui);
        // A window can detach between the input acknowledgement and the
        // first probe. Retry the read once with the normal idle barrier.
        if (root == null && !settle) return snapshot(ui, true);
        if (root == null && allowTap) root = focusedRoot(ui);
        if (root == null) return new byte[0]; // transient window transition
        try {
            Display display = windowManager.getDefaultDisplay();
            display.getRealSize(screen);
            xmlOut.reset();
            XmlSerializer xml = Xml.newSerializer();
            xml.setOutput(xmlOut, "UTF-8");
            xml.startDocument("UTF-8", true);
            xml.startTag(null, "hierarchy");
            xml.attribute(null, "rotation", Integer.toString(display.getRotation()));
            nodes = characters = 0;
            writeNode(xml, root, 0, 0);
            xml.endTag(null, "hierarchy");
            xml.endDocument();
            return xmlOut.toByteArray();
        } finally {
            root.recycle();
        }
    }

    private String clean(CharSequence value) throws IOException {
        if (value == null) return "";
        if (value.length() > 1024 * 1024 - characters) throw new IOException("UI text too long");
        characters += value.length();
        String s = value.toString();
        StringBuilder safe = null;
        for (int i = 0; i < s.length();) {
            int c = s.codePointAt(i);
            if ((c < 32 && c != 9 && c != 10 && c != 13) || (c >= 0xd800 && c <= 0xdfff)
                    || c == 0xfffe || c == 0xffff) {
                if (safe == null) safe = new StringBuilder(s);
                safe.setCharAt(i, '\ufffd');
            }
            i += Character.charCount(c);
        }
        return safe == null ? s : safe.toString();
    }

    private void writeNode(XmlSerializer xml, AccessibilityNodeInfo node, int index, int depth)
            throws IOException {
        if (depth > 96 || ++nodes > 10000) throw new IOException("UI hierarchy too large");
        Rect r = bounds;
        node.getBoundsInScreen(r);
        boolean visible = node.isVisibleToUser() && r.intersect(0, 0, screen.x, screen.y);
        xml.startTag(null, "node");
        xml.attribute(null, "index", Integer.toString(index));
        xml.attribute(null, "text", node.isPassword() ? "" : clean(node.getText()));
        xml.attribute(null, "resource-id", clean(node.getViewIdResourceName()));
        xml.attribute(null, "class", clean(node.getClassName()));
        xml.attribute(null, "package", clean(node.getPackageName()));
        xml.attribute(null, "content-desc", node.isPassword() ? "" : clean(node.getContentDescription()));
        xml.attribute(null, "visible", Boolean.toString(visible));
        xml.attribute(null, "checkable", Boolean.toString(node.isCheckable()));
        xml.attribute(null, "checked", Boolean.toString(node.isChecked()));
        xml.attribute(null, "clickable", Boolean.toString(node.isClickable()));
        xml.attribute(null, "enabled", Boolean.toString(node.isEnabled()));
        xml.attribute(null, "focusable", Boolean.toString(node.isFocusable()));
        xml.attribute(null, "focused", Boolean.toString(node.isFocused()));
        xml.attribute(null, "scrollable", Boolean.toString(node.isScrollable()));
        xml.attribute(null, "long-clickable", Boolean.toString(node.isLongClickable()));
        xml.attribute(null, "password", Boolean.toString(node.isPassword()));
        xml.attribute(null, "selected", Boolean.toString(node.isSelected()));
        boundsText.setLength(0);
        boundsText.append('[').append(r.left).append(',').append(r.top)
                .append("][").append(r.right).append(',').append(r.bottom).append(']');
        xml.attribute(null, "bounds", boundsText.toString());
        int count = node.getChildCount();
        if (count > 10000) throw new IOException("UI hierarchy too wide");
        for (int i = 0; i < count; i++) {
            AccessibilityNodeInfo child = node.getChild(i);
            if (child == null) continue;
            try {
                if (child.isVisibleToUser()) writeNode(xml, child, i, depth + 1);
            } finally {
                child.recycle();
            }
        }
        xml.endTag(null, "node");
    }
}
