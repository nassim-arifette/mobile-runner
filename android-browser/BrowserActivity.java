package org.mobilerunner.browser;

import android.annotation.SuppressLint;
import android.app.Activity;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.drawable.GradientDrawable;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.text.InputType;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import android.view.WindowInsets;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputMethodManager;
import android.webkit.CookieManager;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.EditText;
import android.widget.ImageButton;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.Toast;

import static android.view.ViewGroup.LayoutParams.MATCH_PARENT;
import static org.mobilerunner.browser.BrowserIcons.Icon;

/** A single HTTPS tab for driving a real WebView on a disposable Android device. */
public final class BrowserActivity extends Activity {
    private static final String HOME = "https://www.google.com/";
    private static final int SURFACE = 0xff121419;
    private static final int TEXT = 0xfff0f1f7;
    private static final int ACCENT = 0xffa497ff;

    private LinearLayout toolbar;
    private EditText address;
    private ImageView indicator;
    private ProgressBar progress;
    private WebView web;
    private String currentUrl = HOME;
    private boolean expanded;

    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setBackgroundColor(SURFACE);
        if (Build.VERSION.SDK_INT >= 30) {
            getWindow().setDecorFitsSystemWindows(false);
            root.setOnApplyWindowInsetsListener((view, insets) -> {
                android.graphics.Insets edges = insets.getInsets(WindowInsets.Type.systemBars()
                        | WindowInsets.Type.displayCutout() | WindowInsets.Type.ime());
                view.setPadding(edges.left, edges.top, edges.right, edges.bottom);
                return WindowInsets.CONSUMED;
            });
        }
        web = new WebView(this);
        configureWebView();
        toolbar = createToolbar();
        root.addView(toolbar, MATCH_PARENT, dp(56));
        progress = new ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal);
        progress.setProgressTintList(android.content.res.ColorStateList.valueOf(ACCENT));
        progress.setProgressBackgroundTintList(android.content.res.ColorStateList.valueOf(SURFACE));
        root.addView(progress, MATCH_PARENT, dp(2));
        root.addView(web, new LinearLayout.LayoutParams(MATCH_PARENT, 0, 1));
        setContentView(root);
        web.requestFocus();
        if (state == null || web.restoreState(state) == null) {
            openIntent(getIntent());
        } else {
            updateLocation(web.getUrl());
        }
    }

    @Override protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        if (Intent.ACTION_VIEW.equals(intent.getAction())) openIntent(intent);
    }

    private void openIntent(Intent intent) {
        String url = intent.getDataString();
        navigate(BrowserUrl.allowed(url) ? url : HOME);
    }

    private void navigate(String url) {
        showControls();
        finishEditing();
        web.loadUrl(url);
    }

    private void updateLocation(String url) {
        if (!BrowserUrl.allowed(url)) return;
        if (!origin(currentUrl).equals(origin(url))) showControls();
        currentUrl = url;
        if (!address.hasFocus()) displayLocation();
    }

    private String origin(String url) {
        return Uri.parse(url).getEncodedAuthority();
    }

    private void displayLocation() {
        address.setText(origin(currentUrl));
        address.setSelection(0);
        indicator.setImageDrawable(new BrowserIcons(Icon.LOCK, 0xffbcc2cf));
    }

    @SuppressLint("SetJavaScriptEnabled")
    private void configureWebView() {
        WebSettings settings = web.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(true);
        settings.setAllowFileAccess(false);
        settings.setAllowContentAccess(false);
        settings.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
        settings.setBuiltInZoomControls(true);
        settings.setDisplayZoomControls(false);
        settings.setSupportMultipleWindows(false);
        CookieManager.getInstance().setAcceptThirdPartyCookies(web, false);
        web.setBackgroundColor(SURFACE);
        web.setWebViewClient(new WebViewClient() {
            @Override public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                return !BrowserUrl.allowed(request.getUrl().toString());
            }

            @Override public void onPageStarted(WebView view, String url, Bitmap icon) {
                updateLocation(url);
            }

            @Override public void doUpdateVisitedHistory(WebView view, String url, boolean reload) {
                updateLocation(url);
            }

            @Override public void onPageFinished(WebView view, String url) {
                updateLocation(view.getUrl());
            }

            @Override public boolean onRenderProcessGone(WebView view, android.webkit.RenderProcessGoneDetail detail) {
                Toast.makeText(BrowserActivity.this, "The page closed. Reopen the browser to try again.",
                        Toast.LENGTH_SHORT).show();
                finish();
                return true;
            }
        });
        web.setWebChromeClient(new WebChromeClient() {
            @Override public void onProgressChanged(WebView view, int value) {
                progress.setProgress(value);
                if (!expanded) progress.setVisibility(value < 100 ? View.VISIBLE : View.INVISIBLE);
            }
        });
    }

    private LinearLayout createToolbar() {
        LinearLayout bar = new LinearLayout(this);
        bar.setGravity(Gravity.CENTER_VERTICAL);
        bar.setPadding(dp(4), 0, dp(4), 0);
        bar.addView(button(Icon.HOME, "Home", v -> navigate(HOME)), dp(48), dp(48));

        LinearLayout pill = new LinearLayout(this);
        pill.setGravity(Gravity.CENTER_VERTICAL);
        GradientDrawable background = new GradientDrawable();
        background.setColor(0xff282c35);
        background.setCornerRadius(dp(22));
        pill.setBackground(background);
        indicator = new ImageView(this);
        indicator.setPadding(dp(12), 0, dp(6), 0);
        indicator.setScaleType(ImageView.ScaleType.FIT_CENTER);
        pill.addView(indicator, dp(35), dp(18));
        address = new EditText(this);
        address.setBackground(null);
        address.setPadding(0, 0, 0, 0);
        address.setSingleLine(true);
        address.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI);
        address.setImeOptions(EditorInfo.IME_ACTION_GO | EditorInfo.IME_FLAG_NO_EXTRACT_UI);
        address.setTextDirection(View.TEXT_DIRECTION_LTR);
        address.setTextSize(15);
        address.setTextColor(TEXT);
        address.setHint("Search or enter an address");
        address.setContentDescription("Address and search");
        address.setSelectAllOnFocus(true);
        address.setOnFocusChangeListener((view, focused) -> {
            if (focused) {
                indicator.setImageDrawable(new BrowserIcons(Icon.SEARCH, ACCENT));
                address.setText(currentUrl);
                address.selectAll();
            } else {
                displayLocation();
            }
        });
        address.setOnEditorActionListener((view, action, event) -> {
            if (event != null && event.getKeyCode() != KeyEvent.KEYCODE_ENTER) return false;
            if (event != null && event.getAction() != KeyEvent.ACTION_DOWN) return true;
            String url = BrowserUrl.fromInput(view.getText().toString());
            if (url == null) address.setError("Enter an HTTPS address or search term.");
            else navigate(url);
            return true;
        });
        displayLocation();
        pill.addView(address, new LinearLayout.LayoutParams(0, MATCH_PARENT, 1));
        pill.addView(button(Icon.RELOAD, "Reload", v -> {
            finishEditing();
            web.reload();
        }), dp(44), dp(44));
        bar.addView(pill, new LinearLayout.LayoutParams(0, dp(44), 1));
        bar.addView(button(Icon.EXPAND, "Full screen. Press Back to exit.", v -> {
            finishEditing();
            expanded = true;
            toolbar.setVisibility(View.GONE);
            progress.setVisibility(View.GONE);
        }), dp(48), dp(48));
        return bar;
    }

    private ImageButton button(Icon icon, String name, View.OnClickListener listener) {
        ImageButton button = new ImageButton(this);
        button.setContentDescription(name);
        button.setImageDrawable(new BrowserIcons(icon, TEXT));
        button.setScaleType(ImageView.ScaleType.FIT_XY);
        int padding = dp(icon == Icon.RELOAD ? 13 : 14);
        button.setPadding(padding, padding, padding, padding);
        android.util.TypedValue ripple = new android.util.TypedValue();
        getTheme().resolveAttribute(android.R.attr.selectableItemBackgroundBorderless, ripple, true);
        button.setBackgroundResource(ripple.resourceId);
        button.setOnClickListener(listener);
        return button;
    }

    private void showControls() {
        if (!expanded) return;
        expanded = false;
        toolbar.setVisibility(View.VISIBLE);
        progress.setVisibility(web.getProgress() < 100 ? View.VISIBLE : View.INVISIBLE);
    }

    private void finishEditing() {
        getSystemService(InputMethodManager.class).hideSoftInputFromWindow(address.getWindowToken(), 0);
        web.requestFocus();
        address.clearFocus();
        displayLocation();
    }

    private int dp(int size) {
        return Math.round(size * getResources().getDisplayMetrics().density);
    }

    @Override public void onBackPressed() {
        if (address.hasFocus()) finishEditing();
        else if (expanded) showControls();
        else if (web.canGoBack()) web.goBack();
        else super.onBackPressed();
    }

    @Override protected void onSaveInstanceState(Bundle out) {
        super.onSaveInstanceState(out);
        web.saveState(out);
    }

    @Override protected void onPause() {
        web.onPause();
        super.onPause();
    }

    @Override protected void onResume() {
        super.onResume();
        web.onResume();
    }

    @Override protected void onDestroy() {
        ((LinearLayout) web.getParent()).removeView(web);
        web.destroy();
        super.onDestroy();
    }
}
