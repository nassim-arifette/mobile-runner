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
import android.util.Xml;
import android.view.WindowManager;
import android.view.accessibility.AccessibilityNodeInfo;
import java.io.ByteArrayOutputStream;
import java.io.DataOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.util.concurrent.TimeoutException;
import org.xmlpull.v1.XmlSerializer;

/** Read-only test instrumentation. Runs only inside a disposable emulator. */
@SuppressWarnings("deprecation")
public final class Reader extends Instrumentation {
    private String socketName;
    private final Point screen = new Point();
    private int nodes;
    private int characters;

    @Override public void onCreate(Bundle args) {
        socketName = args.getString("socket");
        start();
    }

    @Override public void onStart() {
        int status = 1;
        try {
            serve();
            status = 0;
        } catch (IOException | RuntimeException e) {
            // Do not write UI data to Android's logs.
        } finally {
            finish(status, new Bundle());
        }
    }

    private void serve() throws IOException {
        if (socketName == null || !socketName.matches("mr-ui-[0-9a-f]{32}")) return;
        UiAutomation ui = getUiAutomation(UiAutomation.FLAG_DONT_SUPPRESS_ACCESSIBILITY_SERVICES);
        AccessibilityServiceInfo info = ui.getServiceInfo();
        info.flags |= AccessibilityServiceInfo.FLAG_REPORT_VIEW_IDS
                | AccessibilityServiceInfo.FLAG_INCLUDE_NOT_IMPORTANT_VIEWS;
        ui.setServiceInfo(info);
        // ADB connects to an abstract Unix socket. Never listen on a TCP port.
        try (LocalServerSocket listener = new LocalServerSocket(socketName);
             LocalSocket client = listener.accept()) {
            int uid = client.getPeerCredentials().getUid();
            if (uid != 2000 && uid != 0) return; // shell or adbd on debug images
            InputStream in = client.getInputStream();
            DataOutputStream out = new DataOutputStream(client.getOutputStream());
            out.writeBytes("MUI1");
            out.flush();
            while (in.read() == 1) {
                byte[] xml = snapshot(ui);
                out.writeInt(xml.length);
                out.write(xml);
                out.flush();
            }
        }
    }

    private byte[] snapshot(UiAutomation ui) throws IOException {
        try {
            ui.waitForIdle(90, 400);
        } catch (TimeoutException busyAnimation) {
            // Animated views may never settle. The caller waits for the requested label.
        }
        if (Build.VERSION.SDK_INT >= 35) ui.clearCache();
        AccessibilityNodeInfo root = ui.getRootInActiveWindow();
        if (root == null) return new byte[0]; // transient window transition
        try {
            WindowManager wm = (WindowManager) getTargetContext().getSystemService(Context.WINDOW_SERVICE);
            wm.getDefaultDisplay().getRealSize(screen);
            ByteArrayOutputStream bytes = new ByteArrayOutputStream(8192);
            XmlSerializer xml = Xml.newSerializer();
            xml.setOutput(bytes, "UTF-8");
            xml.startDocument("UTF-8", true);
            xml.startTag(null, "hierarchy");
            xml.attribute(null, "rotation", Integer.toString(wm.getDefaultDisplay().getRotation()));
            nodes = characters = 0;
            writeNode(xml, root, 0, 0);
            xml.endTag(null, "hierarchy");
            xml.endDocument();
            return bytes.toByteArray();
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
        Rect r = new Rect();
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
        xml.attribute(null, "bounds", "[" + r.left + "," + r.top + "][" + r.right + "," + r.bottom + "]");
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
