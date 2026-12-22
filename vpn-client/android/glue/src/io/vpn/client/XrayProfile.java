package io.vpn.client;

import android.net.Uri;
import org.json.JSONArray;
import org.json.JSONObject;

final class XrayProfile {
    static String config(String input) throws Exception {
        JSONObject config = input.startsWith("{") ? new JSONObject(input) : vless(input);
        JSONArray outbounds = config.getJSONArray("outbounds");
        if (outbounds.length() == 0) throw new IllegalArgumentException();
        config.put("log", new JSONObject().put("loglevel", "none"));
        JSONObject tun = new JSONObject().put("tag", "tun").put("protocol", "tun")
                .put("settings", new JSONObject().put("name", "vpn").put("mtu", 1500));
        // A config built by the Rust core routes by domain, which needs its sniffing settings.
        JSONArray inbounds = config.optJSONArray("inbounds");
        if (inbounds != null && inbounds.length() > 0) {
            tun.putOpt("sniffing", inbounds.getJSONObject(0).optJSONObject("sniffing"));
        }
        config.put("inbounds", new JSONArray().put(tun));
        return config.toString();
    }

    static String config(String input, boolean bypassRussia) throws Exception {
        JSONObject config = new JSONObject(config(input));
        if (!bypassRussia) return config.toString();

        JSONArray outbounds = config.getJSONArray("outbounds");
        String directTag = "android-direct";
        for (int suffix = 0; ; suffix++) {
            boolean taken = false;
            for (int i = 0; i < outbounds.length(); i++) {
                if (directTag.equals(outbounds.getJSONObject(i).optString("tag"))) taken = true;
            }
            if (!taken) break;
            directTag = "android-direct-" + (suffix + 1);
        }
        outbounds.put(new JSONObject().put("tag", directTag).put("protocol", "freedom"));
        JSONObject routing = config.optJSONObject("routing");
        if (routing == null) routing = new JSONObject();
        JSONArray existing = routing.optJSONArray("rules");
        JSONArray rules = new JSONArray().put(new JSONObject().put("type", "field")
                .put("ip", new JSONArray().put("geoip:ru")).put("outboundTag", directTag));
        if (existing != null) {
            for (int i = 0; i < existing.length(); i++) rules.put(existing.get(i));
        }
        routing.put("rules", rules);
        config.put("routing", routing);
        return config.toString();
    }

    static String withProbe(String input, int port, String username, String password) throws Exception {
        JSONObject config = new JSONObject(input);
        JSONArray outbounds = config.getJSONArray("outbounds");
        JSONObject first = outbounds.getJSONObject(0);
        String protocol = first.optString("protocol");
        if ("freedom".equals(protocol) || "blackhole".equals(protocol) || "dns".equals(protocol)) {
            throw new IllegalArgumentException("В конфигурации первым указан прямой выход");
        }
        String tag = first.optString("tag");
        if (tag.isEmpty()) {
            tag = "android-probe-target";
            for (int i = 1; i < outbounds.length(); i++) {
                if (tag.equals(outbounds.getJSONObject(i).optString("tag"))) {
                    tag = "android-probe-target-" + java.util.UUID.randomUUID();
                    break;
                }
            }
            first.put("tag", tag);
        }
        String inboundTag = "android-probe-" + java.util.UUID.randomUUID();
        config.getJSONArray("inbounds").put(new JSONObject()
                .put("tag", inboundTag).put("listen", "127.0.0.1").put("port", port)
                .put("protocol", "socks")
                .put("settings", new JSONObject().put("auth", "password")
                        .put("accounts", new JSONArray().put(new JSONObject()
                                .put("user", username).put("pass", password)))));
        JSONObject routing = config.optJSONObject("routing");
        if (routing == null) routing = new JSONObject();
        JSONArray existing = routing.optJSONArray("rules");
        JSONArray rules = new JSONArray().put(new JSONObject().put("type", "field")
                .put("inboundTag", new JSONArray().put(inboundTag)).put("outboundTag", tag));
        if (existing != null) {
            for (int i = 0; i < existing.length(); i++) rules.put(existing.get(i));
        }
        routing.put("rules", rules);
        config.put("routing", routing);
        return config.toString();
    }

    private static JSONObject vless(String input) throws Exception {
        Uri uri = Uri.parse(input);
        String id = uri.getUserInfo();
        int port = uri.getPort();
        String host = uri.getHost();
        if (!"vless".equals(uri.getScheme()) || host == null || host.isEmpty()
                || port < 1 || port > 65535 || id == null || id.isEmpty()) {
            throw new IllegalArgumentException();
        }
        if (host.startsWith("[") && host.endsWith("]")) host = host.substring(1, host.length() - 1);
        String network = value(uri, "type", "tcp");
        String security = value(uri, "security", "none");
        JSONObject stream = new JSONObject().put("network", network).put("security", security);
        switch (network) {
            case "tcp", "raw" -> {
                if (!"none".equals(value(uri, "headerType", "none"))) throw new IllegalArgumentException();
            }
            case "ws" -> stream.put("wsSettings", new JSONObject()
                    .put("host", value(uri, "host", "")).put("path", value(uri, "path", "/")));
            case "xhttp" -> {
                JSONObject settings = new JSONObject()
                        .put("host", value(uri, "host", ""))
                        .put("path", value(uri, "path", "/"))
                        .put("mode", value(uri, "mode", "auto"));
                if (uri.getQueryParameter("extra") != null) {
                    settings.put("extra", new JSONObject(uri.getQueryParameter("extra")));
                }
                stream.put("xhttpSettings", settings);
            }
            case "grpc" -> stream.put("grpcSettings", new JSONObject()
                    .put("serviceName", value(uri, "serviceName", ""))
                    .put("authority", value(uri, "authority", ""))
                    .put("multiMode", "multi".equals(value(uri, "mode", "gun"))));
            default -> throw new IllegalArgumentException();
        }
        switch (security) {
            case "none" -> {}
            case "tls" -> {
                JSONObject tls = new JSONObject().put("serverName", value(uri, "sni", host))
                        .put("fingerprint", value(uri, "fp", "chrome"));
                String alpn = uri.getQueryParameter("alpn");
                if (alpn != null && !alpn.isEmpty()) {
                    JSONArray protocols = new JSONArray();
                    for (String protocol : alpn.split(",")) protocols.put(protocol);
                    tls.put("alpn", protocols);
                }
                stream.put("tlsSettings", tls);
            }
            case "reality" -> {
                String key = value(uri, "pbk", "");
                if (key.isEmpty()) throw new IllegalArgumentException();
                stream.put("realitySettings", new JSONObject()
                        .put("serverName", value(uri, "sni", host))
                        .put("fingerprint", value(uri, "fp", "chrome"))
                        .put("password", key)
                        .put("shortId", value(uri, "sid", ""))
                        .put("spiderX", value(uri, "spx", "")));
            }
            default -> throw new IllegalArgumentException();
        }
        JSONObject user = new JSONObject().put("id", id)
                .put("encryption", value(uri, "encryption", "none"))
                .put("flow", value(uri, "flow", ""));
        JSONObject server = new JSONObject().put("address", host).put("port", port)
                .put("users", new JSONArray().put(user));
        JSONObject outbound = new JSONObject().put("protocol", "vless").put("tag", "proxy")
                .put("settings", new JSONObject().put("vnext", new JSONArray().put(server)))
                .put("streamSettings", stream);
        return new JSONObject().put("outbounds", new JSONArray().put(outbound));
    }

    private static String value(Uri uri, String key, String fallback) {
        String value = uri.getQueryParameter(key);
        return value == null ? fallback : value;
    }
}
