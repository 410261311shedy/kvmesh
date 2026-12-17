package io.github.pttangent.kvmesh;

import android.accessibilityservice.AccessibilityService;
import android.accessibilityservice.GestureDescription;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.util.DisplayMetrics;
import android.view.Gravity;
import android.view.View;
import android.view.WindowManager;
import android.view.accessibility.AccessibilityEvent;
import android.view.accessibility.AccessibilityNodeInfo;

/**
 * 被控端：用無障礙服務在螢幕上畫游標，並把滑鼠、鍵盤轉成手勢與文字輸入。
 * 左鍵＝點擊／拖曳，右鍵＝返回，中鍵＝主畫面，滾輪＝滑動，Esc＝返回，Win/Cmd 單按＝主畫面。
 */
public class KvService extends AccessibilityService implements Net.Sink {
    static volatile KvService instance;
    static volatile String status = "未啟動";
    static volatile Runnable onStatus;

    private final Handler ui = new Handler(Looper.getMainLooper());
    private Net net;
    private WindowManager wm;
    private Cursor cursor;
    private WindowManager.LayoutParams lp;
    private volatile float cx, cy;
    private volatile boolean moveQueued;

    // 左鍵狀態
    private float downX, downY;
    private long downAt;
    private boolean leftDown, dragged;

    // 鍵盤狀態
    private boolean shift, ctrl, meta, metaOther, caps;

    // 滾輪累積
    private int wheelAcc;
    private boolean wheelQueued;

    @Override
    protected void onServiceConnected() {
        instance = this;
        wm = (WindowManager) getSystemService(WINDOW_SERVICE);
        int[] s = screenSize();
        cx = s[0] / 2f; cy = s[1] / 2f;
        net = new Net(this, this);
        net.start();
    }

    @Override public void onAccessibilityEvent(AccessibilityEvent e) {}
    @Override public void onInterrupt() {}

    @Override
    public void onDestroy() {
        if (net != null) net.stop();
        hideCursor();
        instance = null;
        status("未啟動");
        super.onDestroy();
    }

    // ---------- 狀態 ----------
    @Override
    public void status(String s) {
        status = s;
        Runnable r = onStatus;
        if (r != null) ui.post(r);
    }

    @Override
    public int[] screenSize() {
        if (Build.VERSION.SDK_INT >= 30) {
            Rect b = ((WindowManager) getSystemService(WINDOW_SERVICE)).getCurrentWindowMetrics().getBounds();
            return new int[]{b.width(), b.height()};
        }
        DisplayMetrics m = new DisplayMetrics();
        ((WindowManager) getSystemService(WINDOW_SERVICE)).getDefaultDisplay().getRealMetrics(m);
        return new int[]{m.widthPixels, m.heightPixels};
    }

    // ---------- 游標 ----------
    private static final class Cursor extends View {
        private final Paint fill = new Paint(Paint.ANTI_ALIAS_FLAG), edge = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Path arrow = new Path();
        Cursor(Context c, float d) {
            super(c);
            fill.setColor(Color.WHITE);
            edge.setColor(Color.BLACK);
            edge.setStyle(Paint.Style.STROKE);
            edge.setStrokeWidth(1.5f * d);
            arrow.moveTo(1 * d, 1 * d);
            arrow.lineTo(1 * d, 19 * d);
            arrow.lineTo(6 * d, 14.5f * d);
            arrow.lineTo(9.5f * d, 22 * d);
            arrow.lineTo(12.5f * d, 20.5f * d);
            arrow.lineTo(9 * d, 13.5f * d);
            arrow.lineTo(15 * d, 13.5f * d);
            arrow.close();
        }
        @Override protected void onDraw(Canvas c) { c.drawPath(arrow, fill); c.drawPath(arrow, edge); }
    }

    private void showCursor() {
        ui.post(() -> {
            if (cursor != null) return;
            float d = getResources().getDisplayMetrics().density;
            cursor = new Cursor(this, d);
            lp = new WindowManager.LayoutParams((int) (18 * d), (int) (24 * d),
                    WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
                    WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE | WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE
                            | WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS | WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN,
                    PixelFormat.TRANSLUCENT);
            lp.gravity = Gravity.TOP | Gravity.START;
            if (Build.VERSION.SDK_INT >= 28) lp.layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS;
            lp.x = (int) cx; lp.y = (int) cy;
            try { wm.addView(cursor, lp); } catch (Exception e) { cursor = null; }
        });
    }

    private void hideCursor() {
        ui.post(() -> {
            if (cursor == null) return;
            try { wm.removeView(cursor); } catch (Exception ignored) {}
            cursor = null;
        });
    }

    private void moved() {
        if (cursor == null) showCursor();
        if (moveQueued) return;
        moveQueued = true;
        ui.post(() -> {
            moveQueued = false;
            if (cursor == null || lp == null) return;
            lp.x = (int) cx; lp.y = (int) cy;
            try { wm.updateViewLayout(cursor, lp); } catch (Exception ignored) {}
        });
    }

    private void clamp() {
        int[] s = screenSize();
        cx = Math.max(0, Math.min(s[0] - 1, cx));
        cy = Math.max(0, Math.min(s[1] - 1, cy));
    }

    @Override public void pos(int x, int y) { cx = x; cy = y; clamp(); trackDrag(); moved(); }
    @Override public void rel(int dx, int dy) { cx += dx; cy += dy; clamp(); trackDrag(); moved(); }
    @Override public void enter() { showCursor(); }
    @Override public void leave() { leftDown = false; hideCursor(); }

    private void trackDrag() {
        if (leftDown && (Math.abs(cx - downX) > 12 || Math.abs(cy - downY) > 12)) dragged = true;
    }

    // ---------- 手勢 ----------
    private void gesture(Path p, long dur) {
        GestureDescription.Builder b = new GestureDescription.Builder();
        b.addStroke(new GestureDescription.StrokeDescription(p, 0, Math.max(1, dur)));
        ui.post(() -> dispatchGesture(b.build(), null, null));
    }

    @Override
    public void button(int b, boolean down) {
        if (b == 0) { // 左鍵
            if (down) {
                leftDown = true; dragged = false;
                downX = cx; downY = cy; downAt = SystemClock.uptimeMillis();
            } else if (leftDown) {
                leftDown = false;
                long held = SystemClock.uptimeMillis() - downAt;
                Path p = new Path();
                p.moveTo(downX, downY);
                if (dragged) {
                    p.lineTo(cx, cy);
                    gesture(p, Math.max(120, Math.min(held, 1500)));
                } else {
                    gesture(p, held > 450 ? Math.min(held, 3000) : 40); // 按久一點＝長按
                }
            }
        } else if (down && b == 1) {
            performGlobalAction(GLOBAL_ACTION_BACK);
        } else if (down && b == 2) {
            performGlobalAction(GLOBAL_ACTION_HOME);
        }
    }

    @Override
    public void wheel(int dx, int dy) {
        wheelAcc += dy;
        if (wheelQueued) return;
        wheelQueued = true;
        ui.postDelayed(() -> {
            wheelQueued = false;
            int acc = wheelAcc; wheelAcc = 0;
            if (acc == 0) return;
            int[] s = screenSize();
            float dist = Math.max(-s[1] * 0.6f, Math.min(s[1] * 0.6f, acc / 120f * s[1] * 0.12f));
            float y0 = cy, y1 = cy + dist; // 滾輪往上＝內容往下＝手指往下滑
            if (y1 < 0 || y1 > s[1] - 1) { y0 = Math.max(0, Math.min(s[1] - 1, y0 - (y1 - Math.max(0, Math.min(s[1] - 1, y1))))); y1 = y0 + dist; }
            y0 = Math.max(0, Math.min(s[1] - 1, y0)); y1 = Math.max(0, Math.min(s[1] - 1, y1));
            Path p = new Path();
            p.moveTo(cx, y0);
            p.lineTo(cx, y1);
            gesture(p, 160);
        }, 40);
    }

    // ---------- 鍵盤 ----------
    @Override
    public void key(int vk, boolean down) {
        switch (vk) {
            case 0x10: case 0xA0: case 0xA1: shift = down; return;
            case 0x11: case 0xA2: case 0xA3: ctrl = down; if (down) metaOther = true; return;
            case 0x12: case 0xA4: case 0xA5: return;
            case 0x5B: case 0x5C:
                if (down) { meta = true; metaOther = false; }
                else { meta = false; if (!metaOther) performGlobalAction(GLOBAL_ACTION_HOME); }
                return;
            case 0x14: if (down) caps = !caps; return;
            default: break;
        }
        if (!down) return;
        if (meta) metaOther = true;
        if (vk == 0x1B) { performGlobalAction(GLOBAL_ACTION_BACK); return; }
        AccessibilityNodeInfo n = findFocus(AccessibilityNodeInfo.FOCUS_INPUT);
        if (ctrl || meta) {
            if (n == null) return;
            switch (vk) {
                case 0x43: n.performAction(AccessibilityNodeInfo.ACTION_COPY); break;
                case 0x56: n.performAction(AccessibilityNodeInfo.ACTION_PASTE); break;
                case 0x58: n.performAction(AccessibilityNodeInfo.ACTION_CUT); break;
                case 0x41: {
                    CharSequence t = text(n);
                    Bundle a = new Bundle();
                    a.putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_START_INT, 0);
                    a.putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_END_INT, t.length());
                    n.performAction(AccessibilityNodeInfo.ACTION_SET_SELECTION, a);
                    break;
                }
                default: break;
            }
            return;
        }
        if (n == null) return;
        if (vk == 0x08) { edit(n, "", true, false); return; }
        if (vk == 0x2E) { edit(n, "", false, true); return; }
        if (vk == 0x0D) {
            if (Build.VERSION.SDK_INT >= 30 && n.performAction(android.R.id.accessibilityActionImeEnter)) return;
            edit(n, "\n", false, false);
            return;
        }
        if (vk == 0x25 || vk == 0x27) {
            Bundle a = new Bundle();
            a.putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_MOVEMENT_GRANULARITY_INT, AccessibilityNodeInfo.MOVEMENT_GRANULARITY_CHARACTER);
            a.putBoolean(AccessibilityNodeInfo.ACTION_ARGUMENT_EXTEND_SELECTION_BOOLEAN, shift);
            n.performAction(vk == 0x25 ? AccessibilityNodeInfo.ACTION_PREVIOUS_AT_MOVEMENT_GRANULARITY : AccessibilityNodeInfo.ACTION_NEXT_AT_MOVEMENT_GRANULARITY, a);
            return;
        }
        String ch = Keys.toChar(vk, shift, caps);
        if (ch != null) edit(n, ch, false, false);
    }

    private static CharSequence text(AccessibilityNodeInfo n) {
        CharSequence t = n.getText();
        if (t == null || n.isShowingHintText()) return "";
        return t;
    }

    /** 在游標處插入文字，或刪掉前／後一個字 */
    private void edit(AccessibilityNodeInfo n, String ins, boolean back, boolean del) {
        String t = text(n).toString();
        int s = n.getTextSelectionStart(), e = n.getTextSelectionEnd();
        if (s < 0 || e < 0 || s > t.length() || e > t.length()) { s = e = t.length(); }
        if (s > e) { int x = s; s = e; e = x; }
        if (s == e) {
            if (back && s > 0) s = t.offsetByCodePoints(s, -1);
            if (del && e < t.length()) e = t.offsetByCodePoints(e, 1);
        }
        String nt = t.substring(0, s) + ins + t.substring(e);
        Bundle a = new Bundle();
        a.putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, nt);
        n.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, a);
        int c = s + ins.length();
        Bundle sel = new Bundle();
        sel.putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_START_INT, c);
        sel.putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_END_INT, c);
        n.performAction(AccessibilityNodeInfo.ACTION_SET_SELECTION, sel);
    }

    // ---------- 剪貼簿 ----------
    @Override
    public void clip(String text) {
        ui.post(() -> {
            ClipboardManager cm = (ClipboardManager) getSystemService(CLIPBOARD_SERVICE);
            if (cm != null) cm.setPrimaryClip(ClipData.newPlainText("KVMesh", text));
        });
    }
}
