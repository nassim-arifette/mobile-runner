package org.mobilerunner.browser;

// From the repo root, run with a JDK and no emulator:
// javac -encoding UTF-8 -d artifacts android-browser/BrowserUrl.java tests/BrowserUrlTest.java
// java -cp artifacts org.mobilerunner.browser.BrowserUrlTest
public final class BrowserUrlTest {
    private static void check(String input, String expected) {
        String url = BrowserUrl.fromInput(input);
        if (expected == null ? url != null : !expected.equals(url) || !BrowserUrl.allowed(url)) {
            throw new AssertionError("Unexpected address for " + input + " -> " + url);
        }
    }

    public static void main(String[] args) {
        check("  HTTPS://example.org/a?b=c#d  ", "https://example.org/a?b=c#d");
        check("youtube.com/@NASA", "https://youtube.com/@NASA");
        check("example.org:8443/東京", "https://example.org:8443/東京");
        check("YouTube", "https://www.google.com/search?q=YouTube");
        check("café & 東京", "https://www.google.com/search?q=caf%C3%A9+%26+%E6%9D%B1%E4%BA%AC");
        check("example.org videos", "https://www.google.com/search?q=example.org+videos");
        if (BrowserUrl.allowed("youtube.com") || BrowserUrl.allowed("YouTube")) {
            throw new AssertionError("Page navigation must use an absolute HTTPS URL");
        }
        for (String invalid : new String[] {
                null, " ", "https://", "https:/example.org", "//example.org", "http://example.org",
                "file:///test", "intent://example.org", "JavaScript:alert(1)", "data:text/html,test",
                "javascript:1", "mailto:test@example.org", "https://a@b.org", "a@b.org",
                "https://a.org:password@b.org", "https://a.org\\@b.org", "https://a.org:99999",
                "https://a.org\n@b.org", "https://a%40b.org"
        }) {
            check(invalid, null);
            if (BrowserUrl.allowed(invalid)) throw new AssertionError("Unexpected navigation to " + invalid);
        }
    }
}
