package io.vpn.client;

import android.os.Handler;
import android.os.Looper;

final class Session {
    static final int IDLE = 0, BUSY = 1, XRAY = 2, AWG = 3;
    static final int CHECKING = 0, HEALTHY = 1, FAILED = 2;
    static volatile int state = IDLE;
    static volatile int health = CHECKING;
    static volatile String status = "Отключено";
    static Runnable listener;
    private static final Handler MAIN = new Handler(Looper.getMainLooper());

    static void report(int next, String message) {
        if (next == IDLE || next == BUSY) health = CHECKING;
        status = message;
        state = next;
        MAIN.post(() -> {
            if (listener != null) listener.run();
        });
    }

    static void health(int next, String message) {
        if (state != XRAY && state != AWG) return;
        health = next;
        status = message;
        MAIN.post(() -> {
            if (listener != null) listener.run();
        });
    }
}
