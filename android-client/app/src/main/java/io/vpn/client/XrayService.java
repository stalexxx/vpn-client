package io.vpn.client;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Intent;
import android.content.Context;
import android.net.VpnService;
import android.os.ParcelFileDescriptor;
import engine.Engine;
import java.io.IOException;
import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.net.ServerSocket;
import java.util.UUID;
import java.util.concurrent.Executors;
import java.util.concurrent.ExecutorService;

public final class XrayService extends VpnService {
    static final String START = "io.vpn.client.START_XRAY";
    static final String STOP = "io.vpn.client.STOP_XRAY";
    static final String SWITCH = "io.vpn.client.SWITCH_XRAY";
    private static final ExecutorService WORK = Executors.newSingleThreadExecutor();
    private ParcelFileDescriptor tun;
    private String currentConfig;
    private int probePort;
    private String probeUser;
    private String probePassword;

    @Override public void onCreate() {
        super.onCreate();
        Session.enableTileUpdates(this);
    }

    @Override public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent == null) return START_NOT_STICKY;
        if (STOP.equals(intent.getAction())) {
            TunnelHealth.stop(this);
            WORK.execute(() -> {
                closeTunnel();
                Session.report(Session.IDLE, "Отключено");
                stopSelf(startId);
            });
            return START_NOT_STICKY;
        }
        if (SWITCH.equals(intent.getAction())) {
            String config = intent.getStringExtra("config");
            android.os.ResultReceiver receiver = intent.getParcelableExtra("receiver");
            WORK.execute(() -> switchProfile(config, receiver));
            return START_NOT_STICKY;
        }
        if (!START.equals(intent.getAction())) {
            // Android binds VPN services with its own action. It must never start a new tunnel.
            return START_NOT_STICKY;
        }
        NotificationManager manager = getSystemService(NotificationManager.class);
        NotificationChannel channel = new NotificationChannel("vpn_status_xray", "Статус Xray VPN",
                NotificationManager.IMPORTANCE_DEFAULT);
        channel.setSound(null, null);
        channel.enableVibration(false);
        channel.setShowBadge(false);
        manager.createNotificationChannel(channel);
        startForeground(1, notification(this, "Проверяем подключение…"));
        String config = intent.getStringExtra("config");
        android.os.ResultReceiver receiver = intent.getParcelableExtra("receiver");
        WORK.execute(() -> {
            closeTunnel();
            try {
                tun = new Builder().setSession("Xray").setMtu(1500)
                        .addAddress("172.19.0.1", 30).addRoute("0.0.0.0", 0)
                        .addAddress("fd00:19::1", 126).addRoute("::", 0)
                        .addDnsServer("1.1.1.1")
                        .addDisallowedApplication(getPackageName())
                        .setBlocking(false).establish();
                if (tun == null) throw new IOException("VPN permission revoked");
                File geoFile = new File(getFilesDir(), "geoip.dat");
                try (InputStream source = getAssets().open("geoip.dat");
                     FileOutputStream destination = openFileOutput("geoip.dat", MODE_PRIVATE)) {
                    byte[] buffer = new byte[8192];
                    for (int count; (count = source.read(buffer)) != -1;) {
                        destination.write(buffer, 0, count);
                    }
                }
                try (ServerSocket socket = new ServerSocket(0, 1, java.net.InetAddress.getByName("127.0.0.1"))) {
                    probePort = socket.getLocalPort();
                }
                probeUser = UUID.randomUUID().toString();
                probePassword = UUID.randomUUID().toString();
                String checkedConfig = XrayProfile.withProbe(config, probePort, probeUser, probePassword);
                Engine.start(checkedConfig, tun.getFd(), geoFile.getParent());
                currentConfig = checkedConfig;
                Session.report(Session.XRAY, "Проверяем подключение…");
                TunnelHealth.startXray(this, probePort, probeUser, probePassword);
                if (receiver != null) receiver.send(1, null);
            } catch (Exception | LinkageError error) {
                closeTunnel();
                if (!Session.switching) Session.desiredEngine = Session.IDLE;
                Session.report(Session.IDLE, "Не удалось запустить Xray. Проверьте профиль.");
                if (receiver != null) receiver.send(0, null);
                stopSelf(startId);
            }
        });
        return START_NOT_STICKY;
    }

    private void switchProfile(String config, android.os.ResultReceiver receiver) {
        if (tun == null || currentConfig == null) {
            if (receiver != null) receiver.send(0, null);
            return;
        }
        String oldConfig = currentConfig;
        TunnelHealth.stop(this);
        try {
            String checked = XrayProfile.withProbe(config, probePort, probeUser, probePassword);
            Engine.start(checked, tun.getFd(), getFilesDir().getAbsolutePath());
            currentConfig = checked;
            Session.report(Session.XRAY, "Проверяем подключение…");
            TunnelHealth.startXray(this, probePort, probeUser, probePassword);
            if (receiver != null) receiver.send(1, null);
        } catch (Exception | LinkageError error) {
            boolean restored = false;
            try {
                Engine.start(oldConfig, tun.getFd(), getFilesDir().getAbsolutePath());
                currentConfig = oldConfig;
                Session.report(Session.XRAY, "Проверяем подключение…");
                TunnelHealth.startXray(this, probePort, probeUser, probePassword);
                restored = true;
            } catch (Exception | LinkageError restoreError) {
                closeTunnel();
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

    private static Notification notification(Context context, String message) {
        PendingIntent open = PendingIntent.getActivity(context, 0, new Intent(context, MainActivity.class),
                PendingIntent.FLAG_IMMUTABLE);
        PendingIntent stop = PendingIntent.getService(context, 1, new Intent(context, XrayService.class)
                .setAction(STOP), PendingIntent.FLAG_IMMUTABLE);
        return new Notification.Builder(context, "vpn_status_xray")
                .setSmallIcon(R.drawable.ic_vpn_status).setContentTitle("VPN Client")
                .setContentText(message).setContentIntent(open).setOnlyAlertOnce(true)
                .addAction(new Notification.Action.Builder(null, "Отключить", stop).build())
                .setOngoing(true).build();
    }

    static void updateNotification(Context context, String message) {
        NotificationManager manager = (NotificationManager) context.getSystemService(Context.NOTIFICATION_SERVICE);
        try {
            manager.notify(1, notification(context, message));
        } catch (SecurityException ignored) {}
    }

    private void closeTunnel() {
        if (tun == null) return;
        currentConfig = null;
        try {
            Engine.stop();
        } catch (LinkageError ignored) {
            // The native library can fail to load during startup.
        } finally {
            try { tun.close(); } catch (IOException ignored) {}
            tun = null;
        }
    }

    @Override public void onRevoke() {
        stopSelf();
    }

    @Override public void onDestroy() {
        TunnelHealth.stop(this);
        WORK.execute(() -> {
            closeTunnel();
            if (Session.state == Session.XRAY) Session.report(Session.IDLE, "Отключено");
        });
        super.onDestroy();
    }
}
