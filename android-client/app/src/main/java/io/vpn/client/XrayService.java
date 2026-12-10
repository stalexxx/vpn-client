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
    static final String STOP = "io.vpn.client.STOP_XRAY";
    private static final ExecutorService WORK = Executors.newSingleThreadExecutor();
    private ParcelFileDescriptor tun;

    @Override public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent == null || STOP.equals(intent.getAction())) {
            TunnelHealth.stop(this);
            WORK.execute(() -> {
                closeTunnel();
                Session.report(Session.IDLE, "Отключено");
                stopSelf(startId);
            });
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
                int probePort;
                try (ServerSocket socket = new ServerSocket(0, 1, java.net.InetAddress.getByName("127.0.0.1"))) {
                    probePort = socket.getLocalPort();
                }
                String username = UUID.randomUUID().toString();
                String password = UUID.randomUUID().toString();
                String checkedConfig = XrayProfile.withProbe(config, probePort, username, password);
                Engine.start(checkedConfig, tun.getFd(), geoFile.getParent());
                Session.report(Session.XRAY, "Проверяем подключение…");
                TunnelHealth.startXray(this, probePort, username, password);
            } catch (Exception | LinkageError error) {
                closeTunnel();
                Session.report(Session.IDLE, "Не удалось запустить Xray. Проверьте профиль.");
                stopSelf(startId);
            }
        });
        return START_NOT_STICKY;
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
