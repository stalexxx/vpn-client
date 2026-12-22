package io.vpn.client;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.VpnService;

/** What the app's Rust code calls (vpn-client/src/android.rs): starts, stops and watches the VPN services. */
public final class Bridge {
    static volatile boolean switchFailed;
    private static boolean registered;
    private static boolean awaitingAwgState;
    private static String connectedConfig;

    /** The system's VPN consent screen, or null when consent is already given. */
    public static Intent prepare(Context context) {
        return VpnService.prepare(context);
    }

    /** Session.IDLE, BUSY, XRAY or AWG. */
    public static synchronized int state(Context context) {
        watch(context.getApplicationContext());
        return Session.state;
    }

    /**
     * The public address TunnelHealth saw through the tunnel, or "" while unknown. The app's own requests
     * cannot tell it: XrayService keeps this app outside the VPN.
     */
    public static synchronized String exitIp(Context context) {
        watch(context.getApplicationContext());
        String[] args = Session.statusArgs;
        return Session.health == Session.HEALTHY && Session.statusRes == R.string.status_external_ip
                && args.length > 0 ? args[0] : "";
    }

    public static boolean switchFailed() {
        return switchFailed;
    }

    /** Starts the tunnel, or switches the running one. False while another operation is in progress. */
    public static synchronized boolean connect(Context context, String config, boolean awg) throws Exception {
        Context app = context.getApplicationContext();
        watch(app);
        int previous = Session.state;
        if (previous == Session.BUSY || Session.switching) return false;
        int target = awg ? Session.AWG : Session.XRAY;
        String prepared = awg ? config : XrayProfile.config(config);
        switchFailed = false;
        if (previous == Session.IDLE) {
            Session.desiredEngine = target;
            Session.report(Session.BUSY, R.string.status_starting);
            try {
                app.startForegroundService(new Intent(app, awg ? AwgService.class : XrayService.class)
                        .setAction(awg ? AwgService.START : XrayService.START).putExtra("config", prepared));
            } catch (Exception error) {
                Session.desiredEngine = Session.IDLE;
                Session.report(Session.IDLE, awg ? R.string.error_awg_launch : R.string.error_xray_open);
                throw error;
            }
        } else {
            // ProfileSwitcher reports through a main-thread handler and restores the old profile on failure.
            ProfileSwitcher.start(app, prepared, target,
                    connectedConfig == null ? prepared : connectedConfig, previous);
        }
        connectedConfig = prepared;
        return true;
    }

    public static synchronized void disconnect(Context context) {
        Context app = context.getApplicationContext();
        watch(app);
        int state = Session.state;
        if (state != Session.XRAY && state != Session.AWG) return;
        boolean awg = state == Session.AWG;
        Session.desiredEngine = Session.IDLE;
        Session.report(Session.BUSY, R.string.status_disconnecting);
        app.startService(new Intent(app, awg ? AwgService.class : XrayService.class)
                .setAction(awg ? AwgService.STOP : XrayService.STOP));
    }

    /** AmneziaWG runs in the :awg process and reports its state by broadcast. */
    private static void watch(Context app) {
        if (registered) return;
        registered = true;
        Session.enableTileUpdates(app);
        awaitingAwgState = Session.desiredEngine == Session.IDLE && Session.state == Session.IDLE;
        BroadcastReceiver receiver = new BroadcastReceiver() {
            @Override public void onReceive(Context context, Intent intent) {
                int state = intent.getIntExtra("state", Session.IDLE);
                int health = intent.getIntExtra("health", Session.CHECKING);
                int statusRes = intent.getIntExtra("statusRes", 0);
                String[] statusArgs = intent.getStringArrayExtra("statusArgs");
                if (statusRes == 0) return;
                if (Session.switching || Session.desiredEngine == Session.XRAY) return;
                if (Session.desiredEngine == Session.IDLE) {
                    if (state == Session.AWG && Session.state == Session.IDLE
                            && awaitingAwgState && hasOwnedVpn(context)) {
                        Session.desiredEngine = Session.AWG;
                    } else if (!(state == Session.IDLE && Session.state == Session.BUSY)) {
                        return;
                    }
                }
                awaitingAwgState = false;
                if (state == Session.IDLE) Session.desiredEngine = Session.IDLE;
                Session.report(state, statusRes, statusArgs);
                Session.health = health;
            }
        };
        IntentFilter filter = new IntentFilter(Session.ACTION_STATE);
        if (android.os.Build.VERSION.SDK_INT >= 33) app.registerReceiver(receiver, filter, Context.RECEIVER_NOT_EXPORTED);
        else app.registerReceiver(receiver, filter);
        app.sendBroadcast(new Intent(Session.ACTION_QUERY).setPackage(app.getPackageName()));
    }

    private static boolean hasOwnedVpn(Context context) {
        ConnectivityManager manager = context.getSystemService(ConnectivityManager.class);
        for (Network network : manager.getAllNetworks()) {
            NetworkCapabilities capabilities = manager.getNetworkCapabilities(network);
            if (capabilities != null && capabilities.hasTransport(NetworkCapabilities.TRANSPORT_VPN)
                    && (android.os.Build.VERSION.SDK_INT < 29
                    || capabilities.getOwnerUid() == android.os.Process.myUid())) return true;
        }
        return false;
    }
}
