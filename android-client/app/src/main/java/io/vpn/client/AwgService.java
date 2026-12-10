package io.vpn.client;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.os.IBinder;
import java.io.ByteArrayInputStream;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import org.amnezia.awg.backend.GoBackend;
import org.amnezia.awg.backend.NoopTunnelActionHandler;
import org.amnezia.awg.backend.Tunnel;
import org.amnezia.awg.config.Config;

public final class AwgService extends Service {
    static final String START = "io.vpn.client.START_AWG";
    static final String STOP = "io.vpn.client.STOP_AWG";
    static final String SWITCH = "io.vpn.client.SWITCH_AWG";
    private static final ExecutorService WORK = Executors.newSingleThreadExecutor();
    private GoBackend backend;
    private Config currentConfig;
    private final Tunnel tunnel = new Tunnel() {
        @Override public String getName() { return "AmneziaWG"; }
        @Override public Boolean isIpv4ResolutionPreferred() { return false; }
        @Override public Boolean isMetered() { return false; }
        @Override public void onStateChange(State state) {
            if (state == State.DOWN && Session.state == Session.AWG) {
                TunnelHealth.stop(AwgService.this);
                Session.report(Session.IDLE, "Отключено");
                stopSelf();
            }
        }
    };
    private final BroadcastReceiver query = new BroadcastReceiver() {
        @Override public void onReceive(Context context, Intent intent) { Session.publish(); }
    };

    @Override public void onCreate() {
        super.onCreate();
        Session.enableBroadcast(this);
        IntentFilter filter = new IntentFilter(Session.ACTION_QUERY);
        if (android.os.Build.VERSION.SDK_INT >= 33) registerReceiver(query, filter, Context.RECEIVER_NOT_EXPORTED);
        else registerReceiver(query, filter);
    }

    @Override public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent == null) return START_NOT_STICKY;
        if (STOP.equals(intent.getAction())) {
            android.os.ResultReceiver receiver = intent.getParcelableExtra("receiver");
            TunnelHealth.stop(this);
            Session.report(Session.BUSY, "Отключение…");
            WORK.execute(() -> {
                try {
                    if (backend != null) backend.setState(tunnel, Tunnel.State.DOWN, null);
                    Session.report(Session.IDLE, "Отключено");
                    if (receiver != null) receiver.send(1, null);
                    stopSelf(startId);
                } catch (Exception error) {
                    Session.report(Session.AWG, "Не удалось отключить AmneziaWG");
                    if (receiver != null) receiver.send(0, null);
                }
            });
            return START_NOT_STICKY;
        }
        if (SWITCH.equals(intent.getAction())) {
            String input = intent.getStringExtra("config");
            android.os.ResultReceiver receiver = intent.getParcelableExtra("receiver");
            TunnelHealth.stop(this);
            Session.report(Session.BUSY, "Переключение…");
            WORK.execute(() -> switchProfile(input, receiver));
            return START_NOT_STICKY;
        }
        if (!START.equals(intent.getAction())) return START_NOT_STICKY;
        NotificationManager manager = getSystemService(NotificationManager.class);
        NotificationChannel channel = new NotificationChannel("vpn_status_awg", "Статус AmneziaWG VPN",
                NotificationManager.IMPORTANCE_DEFAULT);
        channel.setSound(null, null);
        channel.enableVibration(false);
        channel.setShowBadge(false);
        manager.createNotificationChannel(channel);
        startForeground(2, notification(this, "Подключаемся…"));
        String input = intent.getStringExtra("config");
        android.os.ResultReceiver receiver = intent.getParcelableExtra("receiver");
        Session.report(Session.BUSY, "Запуск VPN…");
        WORK.execute(() -> {
            try {
                Config config = Config.parse(new ByteArrayInputStream(input.getBytes(StandardCharsets.UTF_8)));
                if (backend == null) backend = new GoBackend(getApplicationContext(), new NoopTunnelActionHandler());
                if (backend.setState(tunnel, Tunnel.State.UP, config) != Tunnel.State.UP) throw new IllegalStateException();
                currentConfig = config;
                reportRunning(config);
                if (receiver != null) receiver.send(1, null);
            } catch (Exception | LinkageError error) {
                TunnelHealth.stop(this);
                Session.report(Session.IDLE, "Не удалось запустить AmneziaWG. Проверьте профиль.");
                if (receiver != null) receiver.send(0, null);
                stopSelf(startId);
            }
        });
        return START_NOT_STICKY;
    }

    private void reportRunning(Config config) {
        boolean defaultRoute = config.getPeers().stream().anyMatch(peer ->
                peer.getAllowedIps().stream().anyMatch(ip -> ip.toString().equals("0.0.0.0/0")));
        Session.report(Session.AWG, "Проверяем подключение…");
        java.util.Set<java.net.InetAddress> addresses = new java.util.HashSet<>();
        for (org.amnezia.awg.config.InetNetwork address : config.getInterface().getAddresses()) {
            addresses.add(address.getAddress());
        }
        TunnelHealth.startAwg(getApplicationContext(), defaultRoute, addresses);
    }

    private void switchProfile(String input, android.os.ResultReceiver receiver) {
        Config oldConfig = currentConfig;
        try {
            if (backend == null || oldConfig == null) throw new IllegalStateException();
            Config config = Config.parse(new ByteArrayInputStream(input.getBytes(StandardCharsets.UTF_8)));
            if (backend.setState(tunnel, Tunnel.State.UP, config) != Tunnel.State.UP) throw new IllegalStateException();
            currentConfig = config;
            reportRunning(config);
            if (receiver != null) receiver.send(1, null);
        } catch (Exception | LinkageError error) {
            boolean restored = backend != null && oldConfig != null && backend.getState(tunnel) == Tunnel.State.UP;
            if (restored) {
                currentConfig = oldConfig;
                reportRunning(oldConfig);
            } else {
                Session.report(Session.IDLE, "Не удалось восстановить прежнее соединение");
                stopSelf();
            }
            if (receiver != null) {
                android.os.Bundle result = new android.os.Bundle();
                result.putBoolean("restored", restored);
                receiver.send(0, result);
            }
        }
    }

    static Notification notification(Context context, String message) {
        PendingIntent open = PendingIntent.getActivity(context, 0, new Intent(context, MainActivity.class),
                PendingIntent.FLAG_IMMUTABLE);
        PendingIntent stop = PendingIntent.getService(context, 2,
                new Intent(context, AwgService.class).setAction(STOP), PendingIntent.FLAG_IMMUTABLE);
        return new Notification.Builder(context, "vpn_status_awg")
                .setSmallIcon(R.drawable.ic_vpn_status).setContentTitle("VPN Client")
                .setContentText(message).setContentIntent(open).setOnlyAlertOnce(true)
                .addAction(new Notification.Action.Builder(null, "Отключить", stop).build())
                .setOngoing(true).build();
    }

    @Override public void onDestroy() {
        unregisterReceiver(query);
        TunnelHealth.stop(this);
        getSystemService(NotificationManager.class).cancel(2);
        WORK.execute(() -> {
            try {
                if (backend != null && backend.getState(tunnel) == Tunnel.State.UP) {
                    backend.setState(tunnel, Tunnel.State.DOWN, null);
                }
            } catch (Exception error) {
                android.util.Log.w("VPN", "Could not stop retired AmneziaWG tunnel");
            }
        });
        super.onDestroy();
    }

    @Override public IBinder onBind(Intent intent) { return null; }
}
