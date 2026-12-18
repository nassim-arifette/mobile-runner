package org.mobilerunner.browser;

import android.graphics.Canvas;
import android.graphics.ColorFilter;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.graphics.drawable.Drawable;

/** Small, resolution-independent toolbar glyphs on a 24 dp grid. */
final class BrowserIcons extends Drawable {
    enum Icon { HOME, RELOAD, EXPAND, SEARCH, LOCK }

    private final Paint stroke = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Path path = new Path();

    BrowserIcons(Icon icon, int color) {
        stroke.setStyle(Paint.Style.STROKE);
        stroke.setStrokeWidth(1.8f);
        stroke.setStrokeCap(Paint.Cap.ROUND);
        stroke.setStrokeJoin(Paint.Join.ROUND);
        stroke.setColor(color);
        switch (icon) {
            case HOME:
                path.moveTo(3, 10); path.lineTo(12, 3); path.lineTo(21, 10);
                path.lineTo(21, 20); path.lineTo(15, 20); path.lineTo(15, 14);
                path.lineTo(9, 14); path.lineTo(9, 20); path.lineTo(3, 20);
                path.close();
                break;
            case RELOAD:
                path.addArc(4, 4, 20, 20, 12, 318);
                path.moveTo(14, 8); path.lineTo(20, 8); path.lineTo(20, 2);
                break;
            case EXPAND:
                for (int x : new int[]{4, 20}) {
                    for (int y : new int[]{4, 20}) {
                        path.moveTo(x, y == 4 ? 9 : 15);
                        path.lineTo(x, y);
                        path.lineTo(x == 4 ? 9 : 15, y);
                    }
                }
                break;
            case SEARCH:
                path.addCircle(10, 10, 6.5f, Path.Direction.CW);
                path.moveTo(15, 15); path.lineTo(21, 21);
                break;
            case LOCK:
                path.addRoundRect(5, 10, 19, 21, 2, 2, Path.Direction.CW);
                path.moveTo(8, 10);
                path.arcTo(8, 2, 16, 10, 180, 180, false);
                path.lineTo(16, 10);
                break;
        }
    }

    @Override public void draw(Canvas canvas) {
        Rect bounds = getBounds();
        int checkpoint = canvas.save();
        canvas.translate(bounds.left, bounds.top);
        canvas.scale(bounds.width() / 24f, bounds.height() / 24f);
        canvas.drawPath(path, stroke);
        canvas.restoreToCount(checkpoint);
    }

    @Override public void setAlpha(int alpha) { stroke.setAlpha(alpha); invalidateSelf(); }
    @Override public void setColorFilter(ColorFilter filter) { stroke.setColorFilter(filter); invalidateSelf(); }
    @Override public int getOpacity() { return PixelFormat.TRANSLUCENT; }
}
