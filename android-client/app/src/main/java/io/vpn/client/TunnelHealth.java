package io.vpn.client;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import java.io.BufferedReader;
import java.io.DataInputStream;
import java.io.InputStreamReader;
import java.net.HttpURLConnection;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;
import javax.net.ssl.HttpsURLConnection;
import javax.net.ssl.SSLSocket;

final class TunnelHealth {
    private static final ScheduledExecutorService WORK = Executors.newSingleThreadScheduledExecutor();
    private static final String HOST = "api.ipify.org";
    private static long generation;

    static synchronized void stop(Context context) {
        generation++;
    }

    static synchronized void startXray(Context context, int port, String user, String password) {
        long current = ++generation;
        Session.health(Session.CHECKING, "Проверяем подключение…");
        WORK.execute(() -> check(context.getApplicationContext(), current, port, user, password, true, null, 0));
    }

    static synchronized void startAwg(Context context, boolean defaultRoute,
                                      java.util.Set<java.net.InetAddress> addresses) {
        long current = ++generation;
        if (!defaultRoute) {
            Session.health(Session.FAILED, "Проверка недоступна: профиль не направляет весь IPv4-трафик в VPN");
            notifyAwg(context, "Маршрут VPN не позволяет проверить IP");
            return;
        }
        Session.health(Session.CHECKING, "Проверяем подключение…");
        notifyAwg(context, "Проверяем подключение…");
        java.util.Set<java.net.InetAddress> expected = new java.util.HashSet<>(addresses);
        long startupDeadline = android.os.SystemClock.elapsedRealtime() + 20000;
        WORK.execute(() -> check(context.getApplicationContext(), current, 0, "", "", false, expected, startupDeadline));
    }

    private static void check(Context context, long current, int port, String user, String password,
                              boolean xray, java.util.Set<java.net.InetAddress> addresses, long startupDeadline) {
        synchronized (TunnelHealth.class) {
            if (current != generation) return;
        }
        String ip = null;
        try {
            ip = xray ? viaSocks(port, user, password) : viaVpn(context, addresses);
        } catch (Exception ignored) {
            // A failed probe is reported without leaking profile details into logs.
        }
        synchronized (TunnelHealth.class) {
            if (current != generation) return;
            boolean healthy = ip != null && isIpAddress(ip);
            boolean starting = !healthy && android.os.SystemClock.elapsedRealtime() < startupDeadline;
            if (healthy) {
                Session.health(Session.HEALTHY, "Внешний IP: " + ip);
                if (xray) XrayService.updateNotification(context, "Подключено · IP " + ip);
                else notifyAwg(context, "Подключено · IP " + ip);
            } else if (!starting) {
                Session.health(Session.FAILED, "Не удалось проверить VPN через ipify. Повторяем…");
                if (xray) XrayService.updateNotification(context, "Не удалось проверить VPN через ipify");
                else notifyAwg(context, "Не удалось проверить VPN через ipify");
            }
            int delay = healthy ? 30 : starting ? 1 : 5;
            long nextDeadline = healthy ? 0 : startupDeadline;
            WORK.schedule(() -> check(context, current, port, user, password, xray, addresses, nextDeadline),
                    delay, TimeUnit.SECONDS);
        }
    }

    private static boolean isIpAddress(String value) {
        if (value.length() > 45 || value.isEmpty()) return false;
        try {
            if (!value.matches("[0-9a-fA-F:.]+")) return false;
            java.net.InetAddress.getByName(value);
            return true;
        } catch (Exception error) {
            return false;
        }
    }

    private static String viaSocks(int port, String user, String password) throws Exception {
        try (Socket socket = new Socket()) {
            socket.connect(new InetSocketAddress("127.0.0.1", port), 7000);
            socket.setSoTimeout(7000);
            DataInputStream in = new DataInputStream(socket.getInputStream());
            java.io.OutputStream out = socket.getOutputStream();
            out.write(new byte[]{5, 1, 2});
            out.flush();
            if (in.readUnsignedByte() != 5 || in.readUnsignedByte() != 2) throw new java.io.IOException();
            byte[] username = user.getBytes(StandardCharsets.UTF_8);
            byte[] secret = password.getBytes(StandardCharsets.UTF_8);
            out.write(new byte[]{1, (byte) username.length});
            out.write(username);
            out.write(secret.length);
            out.write(secret);
            out.flush();
            if (in.readUnsignedByte() != 1 || in.readUnsignedByte() != 0) throw new java.io.IOException();
            byte[] host = HOST.getBytes(StandardCharsets.US_ASCII);
            out.write(new byte[]{5, 1, 0, 3, (byte) host.length});
            out.write(host);
            out.write(new byte[]{1, (byte) 187});
            out.flush();
            if (in.readUnsignedByte() != 5 || in.readUnsignedByte() != 0 || in.readUnsignedByte() != 0)
                throw new java.io.IOException();
            int addressType = in.readUnsignedByte();
            int addressLength;
            if (addressType == 1) addressLength = 4;
            else if (addressType == 4) addressLength = 16;
            else if (addressType == 3) addressLength = in.readUnsignedByte();
            else throw new java.io.IOException();
            byte[] boundAddress = new byte[addressLength + 2];
            in.readFully(boundAddress);
            try (SSLSocket tls = (SSLSocket) HttpsURLConnection.getDefaultSSLSocketFactory()
                    .createSocket(socket, HOST, 443, true)) {
                javax.net.ssl.SSLParameters parameters = tls.getSSLParameters();
                parameters.setEndpointIdentificationAlgorithm("HTTPS");
                tls.setSSLParameters(parameters);
                tls.setSoTimeout(7000);
                tls.startHandshake();
                tls.getOutputStream().write(("GET / HTTP/1.1\r\nHost: " + HOST
                        + "\r\nConnection: close\r\n\r\n").getBytes(StandardCharsets.US_ASCII));
                BufferedReader reader = new BufferedReader(new InputStreamReader(tls.getInputStream(), StandardCharsets.US_ASCII));
                String status = reader.readLine();
                if (status == null || !status.matches("HTTP/1\\.[01] 200(?: .*)?")) throw new java.io.IOException();
                String line;
                boolean chunked = false;
                while ((line = reader.readLine()) != null && !line.isEmpty()) {
                    if (line.toLowerCase(java.util.Locale.ROOT).startsWith("transfer-encoding:")
                            && line.toLowerCase(java.util.Locale.ROOT).contains("chunked")) chunked = true;
                }
                if (chunked) {
                    String size = reader.readLine();
                    if (size == null) throw new java.io.IOException();
                    int length = Integer.parseInt(size.split(";", 2)[0].trim(), 16);
                    if (length < 1 || length > 45) throw new java.io.IOException();
                    char[] data = new char[length];
                    int position = 0;
                    while (position < length) {
                        int count = reader.read(data, position, length - position);
                        if (count < 0) throw new java.io.IOException();
                        position += count;
                    }
                    return new String(data).trim();
                }
                String body = reader.readLine();
                return body == null ? null : body.trim();
            }
        }
    }

    private static String viaVpn(Context context, java.util.Set<java.net.InetAddress> addresses) throws Exception {
        ConnectivityManager manager = (ConnectivityManager) context.getSystemService(Context.CONNECTIVITY_SERVICE);
        for (Network network : manager.getAllNetworks()) {
            NetworkCapabilities capabilities = manager.getNetworkCapabilities(network);
            if (capabilities == null || !capabilities.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) continue;
            if (android.os.Build.VERSION.SDK_INT >= 29
                    && capabilities.getOwnerUid() != android.os.Process.myUid()) continue;
            android.net.LinkProperties link = manager.getLinkProperties(network);
            if (link == null || addresses.isEmpty()) continue;
            java.util.Set<java.net.InetAddress> actual = new java.util.HashSet<>();
            for (android.net.LinkAddress address : link.getLinkAddresses()) {
                actual.add(address.getAddress());
            }
            if (!actual.containsAll(addresses)) continue;
            HttpURLConnection connection = (HttpURLConnection) network.openConnection(new URL("https://" + HOST + "/"));
            connection.setConnectTimeout(7000);
            connection.setReadTimeout(7000);
            connection.setInstanceFollowRedirects(false);
            try {
                if (connection.getResponseCode() != 200) return null;
                try (BufferedReader reader = new BufferedReader(new InputStreamReader(
                        connection.getInputStream(), StandardCharsets.US_ASCII))) {
                    String line = reader.readLine();
                    return line == null ? null : line.trim();
                }
            } finally {
                connection.disconnect();
            }
        }
        return null;
    }

    private static void notifyAwg(Context context, String message) {
        NotificationManager manager = (NotificationManager) context.getSystemService(Context.NOTIFICATION_SERVICE);
        NotificationChannel channel = new NotificationChannel("vpn_status_awg", "Статус AmneziaWG VPN",
                NotificationManager.IMPORTANCE_DEFAULT);
        channel.setSound(null, null);
        channel.enableVibration(false);
        channel.setShowBadge(false);
        manager.createNotificationChannel(channel);
        Notification notification = AwgService.notification(context, message);
        try { manager.notify(2, notification); } catch (SecurityException ignored) {}
    }
}
