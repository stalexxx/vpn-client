package io.vpn.client;

import android.content.Context;
import android.content.Intent;
import android.os.Handler;
import android.os.Looper;

final class Session {
    static final int IDLE = 0, BUSY = 1, XRAY = 2, AWG = 3;
    static final int CHECKING = 0, HEALTHY = 1, FAILED = 2;
    static volatile boolean switching;
    // The UI accepts remote AWG updates only for the engine currently requested by the user.
    static volatile int desiredEngine = IDLE;
    static volatile int state = IDLE;
    // Until the first local report, an already-running VPN may belong to the other process.
    static volatile boolean stateKnown;
    static volatile int health = CHECKING;
    static volatile String status = "Отключено";
    static Runnable listener;
    static Runnable tileListener;
    private static Context tileContext;
    private static Context broadcastContext;
    static final String ACTION_STATE = "io.vpn.client.AWG_STATE";
    static final String ACTION_QUERY = "io.vpn.client.AWG_QUERY";
    private static final Handler MAIN = new Handler(Looper.getMainLooper());

    static void enableBroadcast(Context context) {
        broadcastContext = context.getApplicationContext();
    }

    static void enableTileUpdates(Context context) {
        tileContext = context.getApplicationContext();
    }

    private static void refreshTile() {
        if (tileListener != null) tileListener.run();
        else if (tileContext != null) android.service.quicksettings.TileService.requestListeningState(
                tileContext, new android.content.ComponentName(tileContext, VpnTileService.class));
    }

    static void publish() {
        if (broadcastContext == null) return;
        Intent intent = new Intent(ACTION_STATE).setPackage(broadcastContext.getPackageName());
        intent.putExtra("state", state).putExtra("health", health).putExtra("status", status);
        broadcastContext.sendBroadcast(intent);
    }

    static void report(int next, String message) {
        if (next == IDLE || next == BUSY) health = CHECKING;
        status = message;
        state = next;
        stateKnown = true;
        publish();
        MAIN.post(() -> {
            if (listener != null) listener.run();
            refreshTile();
        });
    }

    static void health(int next, String message) {
        if (state != XRAY && state != AWG) return;
        health = next;
        status = message;
        publish();
        MAIN.post(() -> {
            if (listener != null) listener.run();
            refreshTile();
        });
    }
}
