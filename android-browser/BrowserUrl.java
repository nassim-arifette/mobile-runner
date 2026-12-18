package org.mobilerunner.browser;

import java.io.UnsupportedEncodingException;
import java.net.URI;
import java.net.URISyntaxException;
import java.net.URLEncoder;
import java.util.regex.Pattern;

/** Separate address-bar input from page navigation. Only typed text can start a search. */
final class BrowserUrl {
    private static final Pattern SCHEME = Pattern.compile("^[a-zA-Z][a-zA-Z0-9+.\\-]*:");

    private BrowserUrl() {}

    static boolean allowed(String url) {
        if (url == null || !url.regionMatches(true, 0, "https://", 0, 8)) return false;
        try {
            URI uri = new URI(url);
            return uri.getHost() != null && !uri.getHost().isEmpty()
                    && uri.getRawUserInfo() == null && uri.getPort() <= 65535
                    && url.indexOf('\\') < 0;
        } catch (URISyntaxException invalid) {
            return false;
        }
    }

    static String fromInput(String input) {
        if (input == null) return null;
        String text = input.trim();
        if (text.isEmpty() || text.startsWith("//")) return null;
        for (int i = 0; i < text.length(); i++) {
            if (Character.isISOControl(text.charAt(i))) return null;
        }
        if (text.regionMatches(true, 0, "https:", 0, 6)) {
            String url = "https:" + text.substring(6);
            return allowed(url) ? url : null;
        }

        // A dotted host with a port can also look like a URI scheme.
        String authority = text.split("[/?#]", 2)[0];
        String host = authority.split(":", 2)[0];
        boolean address = host.contains(".") || host.equalsIgnoreCase("localhost") || host.startsWith("[");
        if (address && !text.contains(" ")) {
            String url = "https://" + text;
            return allowed(url) ? url : null;
        }
        if (SCHEME.matcher(text).find() || authority.contains("@")) return null;
        try {
            return "https://www.google.com/search?q=" + URLEncoder.encode(text, "UTF-8");
        } catch (UnsupportedEncodingException impossible) {
            throw new AssertionError(impossible);
        }
    }
}
