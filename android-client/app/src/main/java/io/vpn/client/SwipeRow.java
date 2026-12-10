package io.vpn.client;

import android.content.Context;
import android.view.MotionEvent;
import android.view.ViewConfiguration;
import android.widget.LinearLayout;

final class SwipeRow extends LinearLayout {
    private final int touchSlop;
    private final float deleteDistance;
    private float startX;
    private float startY;
    private boolean swiping;
    private Runnable onSwipe;

    SwipeRow(Context context) {
        super(context);
        touchSlop = ViewConfiguration.get(context).getScaledTouchSlop();
        deleteDistance = 72 * getResources().getDisplayMetrics().density;
    }

    void setOnSwipe(Runnable action) {
        onSwipe = action;
    }

    @Override public boolean onInterceptTouchEvent(MotionEvent event) {
        if (event.getActionMasked() == MotionEvent.ACTION_DOWN) {
            startX = event.getX();
            startY = event.getY();
            swiping = false;
        } else if (event.getActionMasked() == MotionEvent.ACTION_MOVE && onSwipe != null) {
            float dx = event.getX() - startX;
            float dy = event.getY() - startY;
            if (dx < -touchSlop && Math.abs(dx) > Math.abs(dy) * 1.5f) {
                swiping = true;
                getParent().requestDisallowInterceptTouchEvent(true);
                return true;
            }
        }
        return super.onInterceptTouchEvent(event);
    }

    @Override public boolean onTouchEvent(MotionEvent event) {
        if (event.getActionMasked() == MotionEvent.ACTION_DOWN) {
            startX = event.getX();
            startY = event.getY();
            swiping = false;
            return super.onTouchEvent(event);
        }
        if (!swiping && event.getActionMasked() == MotionEvent.ACTION_MOVE && onSwipe != null) {
            float dx = event.getX() - startX;
            float dy = event.getY() - startY;
            if (dx < -touchSlop && Math.abs(dx) > Math.abs(dy) * 1.5f) {
                swiping = true;
                cancelLongPress();
                setPressed(false);
                getParent().requestDisallowInterceptTouchEvent(true);
            }
        }
        if (!swiping) return super.onTouchEvent(event);
        switch (event.getActionMasked()) {
            case MotionEvent.ACTION_MOVE:
                setTranslationX(Math.max(-deleteDistance, Math.min(0, event.getX() - startX)));
                return true;
            case MotionEvent.ACTION_UP:
                boolean delete = getTranslationX() <= -deleteDistance * 0.8f;
                animate().translationX(0).setDuration(150).start();
                swiping = false;
                getParent().requestDisallowInterceptTouchEvent(false);
                if (delete && onSwipe != null) onSwipe.run();
                return true;
            case MotionEvent.ACTION_CANCEL:
                animate().translationX(0).setDuration(150).start();
                swiping = false;
                getParent().requestDisallowInterceptTouchEvent(false);
                return true;
            default:
                return true;
        }
    }
}
