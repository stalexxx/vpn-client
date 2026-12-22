package io.vpn.client;

import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.VpnService;
import android.os.Build;
import android.service.quicksettings.Tile;
import android.service.quicksettings.TileService;
import org.json.JSONArray;
import org.json.JSONObject;

public final class VpnTileService extends TileService {
    private final Runnable refresh = this::updateTile;
    private boolean registered;
    @Override public void onCreate() {
        super.onCreate();
        Session.enableTileUpdates(this);
    }
    @Override protected void attachBaseContext(Context base) {
        super.attachBaseContext(Locales.wrap(base));
    }
    private final BroadcastReceiver awgState = new BroadcastReceiver() {
        @Override public void onReceive(Context context, Intent intent) {
            int state = intent.getIntExtra("state", Session.IDLE);
            int health = intent.getIntExtra("health", Session.CHECKING);
            int statusRes = intent.getIntExtra("statusRes", 0);
            String[] statusArgs = intent.getStringArrayExtra("statusArgs");
            if (statusRes == 0 || Session.switching || Session.desiredEngine == Session.XRAY) return;
            if (Session.desiredEngine == Session.IDLE) {
                if (state == Session.AWG && Session.state == Session.IDLE && activeEngine() == Session.AWG)
                    Session.desiredEngine = Session.AWG;
                else if (!(state == Session.IDLE && Session.state == Session.BUSY)) return;
            }
            if (state == Session.IDLE) Session.desiredEngine = Session.IDLE;
            Session.report(state, statusRes, statusArgs);
            Session.health = health;
            updateTile();
        }
    };

    @Override public void onStartListening() {
        super.onStartListening();
        Session.tileListener = refresh;
        if (!registered) {
            IntentFilter filter = new IntentFilter(Session.ACTION_STATE);
            if (Build.VERSION.SDK_INT >= 33) registerReceiver(awgState, filter, Context.RECEIVER_NOT_EXPORTED);
            else registerReceiver(awgState, filter);
            registered = true;
        }
        sendBroadcast(new Intent(Session.ACTION_QUERY).setPackage(getPackageName()));
        updateTile();
    }

    @Override public void onStopListening() {
        if (Session.tileListener == refresh) Session.tileListener = null;
        if (registered) { unregisterReceiver(awgState); registered = false; }
        super.onStopListening();
    }

    @Override public void onClick() {
        super.onClick();
        if (isLocked()) unlockAndRun(this::toggle);
        else toggle();
    }

    private void toggle() {
        if (Session.state == Session.BUSY || Session.switching) return;
        int engine = Session.stateKnown ? Session.state : activeEngine();
        if (engine == Session.XRAY || engine == Session.AWG) {
            Session.desiredEngine = Session.IDLE;
            Session.report(Session.BUSY, R.string.status_disconnecting);
            Intent stop = new Intent(this, engine == Session.XRAY ? XrayService.class : AwgService.class)
                    .setAction(engine == Session.XRAY ? XrayService.STOP : AwgService.STOP);
            if (engine == Session.AWG) stop.putExtra("receiver", awgResult(false));
            startService(stop);
            return;
        }
        if (VpnService.prepare(this) != null) { openApp(); return; }
        try {
            android.content.SharedPreferences prefs = getSharedPreferences("MainActivity", MODE_PRIVATE);
            String selected = prefs.getString("selected", "");
            JSONArray profiles = new JSONArray(prefs.getString("profiles", "[]"));
            JSONObject profile = null;
            for (int i = 0; i < profiles.length(); i++) {
                JSONObject item = profiles.getJSONObject(i);
                if (selected.equals(item.optString("id"))) { profile = item; break; }
            }
            if (profile == null) { openApp(); return; }
            String input = profile.getString("input");
            boolean awg = input.trim().startsWith("[Interface]");
            String config = awg ? input : XrayProfile.config(input, prefs.getBoolean("routing_russia", true));
            Session.desiredEngine = awg ? Session.AWG : Session.XRAY;
            Session.report(Session.BUSY, R.string.status_starting);
            Intent start = new Intent(this, awg ? AwgService.class : XrayService.class)
                    .setAction(awg ? AwgService.START : XrayService.START).putExtra("config", config);
            if (awg) start.putExtra("receiver", awgResult(true));
            startForegroundService(start);
        } catch (Exception error) {
            Session.desiredEngine = Session.IDLE;
            Session.report(Session.IDLE, R.string.error_vpn_start);
            openApp();
        }
    }

    private android.os.ResultReceiver awgResult(boolean starting) {
        return new android.os.ResultReceiver(new android.os.Handler(android.os.Looper.getMainLooper())) {
            @Override protected void onReceiveResult(int resultCode, android.os.Bundle data) {
                if (Session.switching || Session.desiredEngine != (starting ? Session.AWG : Session.IDLE)) return;
                if (resultCode == 1) Session.report(starting ? Session.AWG : Session.IDLE,
                        starting ? R.string.status_connecting : R.string.status_disconnected);
                else {
                    Session.desiredEngine = starting ? Session.IDLE : Session.AWG;
                    Session.report(starting ? Session.IDLE : Session.AWG,
                            starting ? R.string.error_awg_launch : R.string.error_awg_stop);
                }
                if (starting && resultCode == 1)
                    sendBroadcast(new Intent(Session.ACTION_QUERY).setPackage(getPackageName()));
            }
        };
    }

    private int activeEngine() {
        ConnectivityManager manager = getSystemService(ConnectivityManager.class);
        for (Network network : manager.getAllNetworks()) {
            NetworkCapabilities caps = manager.getNetworkCapabilities(network);
            if (caps == null || !caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) continue;
            if (Build.VERSION.SDK_INT >= 29 && caps.getOwnerUid() != android.os.Process.myUid()) continue;
            try {
                android.content.SharedPreferences prefs = getSharedPreferences("MainActivity", MODE_PRIVATE);
                String selected = prefs.getString("selected", "");
                JSONArray profiles = new JSONArray(prefs.getString("profiles", "[]"));
                for (int i = 0; i < profiles.length(); i++) {
                    JSONObject profile = profiles.getJSONObject(i);
                    if (selected.equals(profile.optString("id")))
                        return profile.optString("input").trim().startsWith("[Interface]") ? Session.AWG : Session.XRAY;
                }
            } catch (Exception ignored) { }
        }
        return Session.IDLE;
    }

    private void updateTile() {
        Tile tile = getQsTile();
        if (tile == null) return;
        int state = Session.state;
        if (state == Session.IDLE && !Session.stateKnown) state = activeEngine();
        boolean active = state == Session.XRAY || state == Session.AWG;
        tile.setLabel("VPN");
        tile.setState(active ? Tile.STATE_ACTIVE : state == Session.BUSY ? Tile.STATE_UNAVAILABLE : Tile.STATE_INACTIVE);
        if (Build.VERSION.SDK_INT >= 29) {
            String subtitle = Locales.getString(this, state == Session.BUSY ? R.string.status_wait
                    : !active ? R.string.status_disconnected
                    : Session.health == Session.HEALTHY ? R.string.status_connected
                    : Session.health == Session.FAILED ? R.string.status_unverified : R.string.status_checking);
            tile.setSubtitle(subtitle);
        }
        tile.updateTile();
    }

    private void openApp() {
        Intent intent = getPackageManager().getLaunchIntentForPackage(getPackageName()).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        if (Build.VERSION.SDK_INT >= 34) {
            PendingIntent pending = PendingIntent.getActivity(this, 0, intent,
                    PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
            startActivityAndCollapse(pending);
        } else startActivityAndCollapse(intent);
    }
}
