package io.vpn.client;

import android.app.NotificationChannel;
import android.app.NotificationManager;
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
    // The status is a resource id so every process renders it in the language of its own context.
    static volatile int statusRes = R.string.status_disconnected;
    static volatile String[] statusArgs = new String[0];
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
        intent.putExtra("state", state).putExtra("health", health)
                .putExtra("statusRes", statusRes).putExtra("statusArgs", statusArgs);
        broadcastContext.sendBroadcast(intent);
    }

    static String statusText(Context context) {
        return Locales.getString(context, statusRes, (Object[]) statusArgs);
    }

    /** Channel ids stay stable; the localized name is re-applied whenever a channel is ensured. */
    static String channelId(int engine) {
        return engine == XRAY ? "vpn_status_xray" : "vpn_status_awg";
    }

    static void ensureChannel(Context context, int engine) {
        NotificationManager manager = context.getSystemService(NotificationManager.class);
        if (manager == null) return;
        NotificationChannel channel = new NotificationChannel(channelId(engine),
                Locales.getString(context, engine == XRAY ? R.string.channel_xray : R.string.channel_awg),
                NotificationManager.IMPORTANCE_DEFAULT);
        channel.setSound(null, null);
        channel.enableVibration(false);
        channel.setShowBadge(false);
        manager.createNotificationChannel(channel);
    }

    static void report(int next, int resId, String... args) {
        if (next == IDLE || next == BUSY) health = CHECKING;
        statusRes = resId;
        statusArgs = args == null ? new String[0] : args;
        state = next;
        stateKnown = true;
        publish();
        notifyListeners();
    }

    static void report(int next) {
        report(next, statusRes, statusArgs);
    }

    static void health(int next, int resId, String... args) {
        if (state != XRAY && state != AWG) return;
        health = next;
        statusRes = resId;
        statusArgs = args == null ? new String[0] : args;
        publish();
        notifyListeners();
    }

    private static void notifyListeners() {
        MAIN.post(() -> {
            if (listener != null) listener.run();
            refreshTile();
        });
    }
}
