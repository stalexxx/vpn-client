package io.vpn.client;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Intent;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.Drawable;
import android.net.Uri;
import android.net.VpnService;
import android.os.Bundle;
import android.text.InputType;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import android.widget.Toast;
import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.UUID;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import org.json.JSONArray;
import org.json.JSONObject;
import org.amnezia.awg.backend.GoBackend;
import org.amnezia.awg.backend.NoopTunnelActionHandler;
import org.amnezia.awg.backend.Tunnel;
import org.amnezia.awg.config.Config;

public final class MainActivity extends Activity {
    private static final int VPN_PERMISSION = 1, OPEN_PROFILE = 2, MAX_SIZE = 256 * 1024;
    private static final int BG = Color.rgb(10, 17, 23), CARD = Color.rgb(24, 35, 43);
    private static final int TEXT = Color.rgb(239, 246, 241), MUTED = Color.rgb(152, 171, 169);
    private static final int ACCENT = Color.rgb(167, 235, 190);
    private static final ExecutorService WORK = Executors.newSingleThreadExecutor();
    private static GoBackend awg;
    private static final Tunnel AWG = new Tunnel() {
        @Override public String getName() { return "AmneziaWG"; }
        @Override public Boolean isIpv4ResolutionPreferred() { return false; }
        @Override public Boolean isMetered() { return false; }
        @Override public void onStateChange(State state) {
            if (state == State.DOWN && Session.state == Session.AWG) {
                Session.report(Session.IDLE, "Отключено");
            }
        }
    };

    private static final class Profile {
        String id, name, input;
        Profile(String id, String name, String input) {
            this.id = id;
            this.name = name;
            this.input = input;
        }
        boolean isAwg() { return input.trim().startsWith("[Interface]"); }
    }

    private final ArrayList<Profile> profiles = new ArrayList<>();
    private String selectedId;
    private LinearLayout list;
    private TextView status, selectedLabel, actionLabel;
    private Button toggle, add, routingButton;
    private final Runnable refresh = this::render;

    @Override public void onCreate(Bundle savedState) {
        super.onCreate(savedState);
        if (android.os.Build.VERSION.SDK_INT >= 33
                && checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS)
                != android.content.pm.PackageManager.PERMISSION_GRANTED) {
            requestPermissions(new String[]{android.Manifest.permission.POST_NOTIFICATIONS}, 3);
        }
        getWindow().setStatusBarColor(BG);
        getWindow().setNavigationBarColor(BG);
        loadProfiles();

        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(dp(24), dp(16), dp(24), 0);
        root.setBackgroundColor(BG);
        root.setFitsSystemWindows(true);

        LinearLayout header = new LinearLayout(this);
        header.setGravity(Gravity.CENTER_VERTICAL);
        TextView brand = label("VPN", 25, TEXT, true);
        header.addView(brand, new LinearLayout.LayoutParams(0, dp(50), 1));
        add = new Button(this);
        add.setText("+ ДОБАВИТЬ");
        add.setTextSize(12);
        add.setTextColor(ACCENT);
        add.setAllCaps(false);
        add.setBackground(shape(CARD, 20));
        add.setOnClickListener(v -> showAddDialog());
        header.addView(add, new LinearLayout.LayoutParams(dp(125), dp(44)));
        root.addView(header);
        routingButton = new Button(this);
        routingButton.setAllCaps(false);
        routingButton.setTextSize(13);
        routingButton.setTextColor(MUTED);
        routingButton.setBackground(shape(CARD, 14));
        routingButton.setOnClickListener(v -> showRouting());
        LinearLayout.LayoutParams routingParams = new LinearLayout.LayoutParams(-1, dp(44));
        routingParams.topMargin = dp(12);
        root.addView(routingButton, routingParams);

        LinearLayout hero = new LinearLayout(this);
        hero.setOrientation(LinearLayout.VERTICAL);
        hero.setGravity(Gravity.CENTER);
        LinearLayout.LayoutParams heroParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, 0, 1);
        heroParams.topMargin = dp(12);
        root.addView(hero, heroParams);

        status = label("", 15, MUTED, false);
        status.setGravity(Gravity.CENTER);
        status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        hero.addView(status);

        toggle = new Button(this);
        toggle.setAllCaps(false);
        toggle.setTextSize(16);
        toggle.setTypeface(Typeface.DEFAULT, Typeface.NORMAL);
        toggle.setOnClickListener(v -> toggle());
        LinearLayout.LayoutParams buttonParams = new LinearLayout.LayoutParams(dp(168), dp(168));
        buttonParams.topMargin = dp(24);
        hero.addView(toggle, buttonParams);

        actionLabel = label("", 19, TEXT, true);
        actionLabel.setGravity(Gravity.CENTER);
        LinearLayout.LayoutParams actionParams = new LinearLayout.LayoutParams(-1, -2);
        actionParams.topMargin = dp(22);
        hero.addView(actionLabel, actionParams);
        selectedLabel = label("", 14, MUTED, false);
        selectedLabel.setGravity(Gravity.CENTER);
        LinearLayout.LayoutParams selectedParams = new LinearLayout.LayoutParams(-1, -2);
        selectedParams.topMargin = dp(8);
        hero.addView(selectedLabel, selectedParams);

        TextView heading = label("Конфигурации", 19, TEXT, true);
        LinearLayout.LayoutParams headingParams = new LinearLayout.LayoutParams(-1, -2);
        headingParams.bottomMargin = dp(12);
        root.addView(heading, headingParams);

        ScrollView scroll = new ScrollView(this);
        scroll.setFillViewport(false);
        list = new LinearLayout(this);
        list.setOrientation(LinearLayout.VERTICAL);
        scroll.addView(list);
        root.addView(scroll, new LinearLayout.LayoutParams(-1, dp(220)));
        setContentView(root);
        render();
    }

    private int dp(int value) {
        return (int) (value * getResources().getDisplayMetrics().density + 0.5f);
    }

    private GradientDrawable shape(int color, int radius) {
        GradientDrawable background = new GradientDrawable();
        background.setColor(color);
        background.setCornerRadius(dp(radius));
        return background;
    }

    private TextView label(String value, int size, int color, boolean bold) {
        TextView text = new TextView(this);
        text.setText(value);
        text.setTextSize(size);
        text.setTextColor(color);
        if (bold) text.setTypeface(Typeface.DEFAULT, Typeface.BOLD);
        return text;
    }

    private void loadProfiles() {
        String raw = getPreferences(MODE_PRIVATE).getString("profiles", "[]");
        selectedId = getPreferences(MODE_PRIVATE).getString("selected", "");
        try {
            JSONArray array = new JSONArray(raw);
            for (int i = 0; i < array.length(); i++) {
                JSONObject entry = array.getJSONObject(i);
                profiles.add(new Profile(entry.getString("id"), entry.getString("name"),
                        entry.getString("input")));
            }
        } catch (Exception error) {
            Toast.makeText(this, "Не удалось прочитать сохранённые конфигурации", Toast.LENGTH_LONG).show();
        }
    }

    private void saveProfiles() {
        JSONArray array = new JSONArray();
        try {
            for (Profile profile : profiles) {
                array.put(new JSONObject().put("id", profile.id).put("name", profile.name)
                        .put("input", profile.input));
            }
        } catch (Exception error) {
            Toast.makeText(this, "Не удалось сохранить конфигурации", Toast.LENGTH_LONG).show();
            return;
        }
        getPreferences(MODE_PRIVATE).edit().putString("profiles", array.toString())
                .putString("selected", selectedId).apply();
    }

    private Profile selected() {
        for (Profile profile : profiles) if (profile.id.equals(selectedId)) return profile;
        return null;
    }

    @Override protected void onResume() {
        super.onResume();
        Session.listener = refresh;
        render();
    }

    @Override protected void onPause() {
        if (Session.listener == refresh) Session.listener = null;
        super.onPause();
    }

    private void render() {
        if (status == null) return;
        int state = Session.state;
        boolean connected = state == Session.XRAY || state == Session.AWG;
        boolean idle = state == Session.IDLE;
        Profile current = selected();
        status.setText(Session.status);
        boolean verified = connected && Session.health == Session.HEALTHY;
        status.setTextColor(verified ? ACCENT : Session.health == Session.FAILED && connected
                ? Color.rgb(255, 166, 146) : MUTED);
        toggle.setText("");
        Drawable icon = getDrawable(io.vpn.client.R.drawable.ic_power).mutate();
        icon.setTint(verified ? BG : ACCENT);
        icon.setBounds(0, 0, dp(56), dp(56));
        toggle.setCompoundDrawables(null, icon, null, null);
        toggle.setGravity(Gravity.CENTER);
        toggle.setBackground(shape(verified ? ACCENT : CARD, 100));
        toggle.setContentDescription(connected ? "Отключить VPN" : "Подключить VPN");
        toggle.setEnabled(state != Session.BUSY);
        actionLabel.setText(connected
                ? Session.health == Session.HEALTHY ? "Подключено"
                    : Session.health == Session.CHECKING ? "Проверка…" : "Нет соединения"
                : state == Session.BUSY ? "Подождите…" : "Подключить");
        selectedLabel.setText(current == null ? "Выберите конфигурацию" : current.name);
        routingButton.setText(bypassRussia() ? "Маршрутизация · Россия напрямую" : "Маршрутизация · всё через VPN");
        routingButton.setEnabled(idle);
        routingButton.setAlpha(idle ? 1f : 0.5f);
        add.setEnabled(idle);
        add.setAlpha(idle ? 1f : 0.45f);
        list.removeAllViews();
        if (profiles.isEmpty()) {
            TextView empty = label("Добавьте ссылку или файл конфигурации", 14, MUTED, false);
            empty.setPadding(dp(16), dp(20), dp(16), dp(20));
            empty.setBackground(shape(CARD, 16));
            list.addView(empty);
            return;
        }
        for (Profile profile : profiles) {
            boolean active = profile.id.equals(selectedId);
            LinearLayout row = new LinearLayout(this);
            row.setGravity(Gravity.CENTER_VERTICAL);
            row.setPadding(dp(16), dp(12), dp(12), dp(12));
            row.setBackground(shape(CARD, 16));
            LinearLayout details = new LinearLayout(this);
            details.setOrientation(LinearLayout.VERTICAL);
            TextView name = label(profile.name, 16, TEXT, true);
            name.setSingleLine(true);
            details.addView(name);
            TextView protocol = label(profile.isAwg() ? "AmneziaWG" : "Xray", 13, MUTED, false);
            details.addView(protocol);
            row.addView(details, new LinearLayout.LayoutParams(0, -2, 1));
            TextView marker = label(active ? "✓" : "○", 21, active ? ACCENT : MUTED, false);
            marker.setPadding(dp(12), 0, dp(12), 0);
            row.addView(marker);
            row.setAlpha(idle || active ? 1f : 0.5f);
            row.setOnClickListener(v -> {
                if (!idle) return;
                selectedId = profile.id;
                saveProfiles();
                render();
            });
            TextView menu = label("⋮", 26, MUTED, false);
            menu.setGravity(Gravity.CENTER);
            menu.setContentDescription("Действия с конфигурацией " + profile.name);
            menu.setOnClickListener(v -> profileMenu(profile));
            row.addView(menu, new LinearLayout.LayoutParams(dp(44), dp(44)));
            row.setOnLongClickListener(v -> {
                profileMenu(profile);
                return true;
            });
            LinearLayout.LayoutParams rowParams = new LinearLayout.LayoutParams(-1, -2);
            rowParams.bottomMargin = dp(8);
            list.addView(row, rowParams);
        }
    }

    private boolean bypassRussia() {
        return getPreferences(MODE_PRIVATE).getBoolean("routing_russia", true);
    }

    private void showRouting() {
        String[] options = {"Российские IP-сети напрямую", "Всё через VPN"};
        new AlertDialog.Builder(this).setTitle("Маршрутизация Xray")
                .setSingleChoiceItems(options, bypassRussia() ? 0 : 1, (dialog, which) -> {
                    getPreferences(MODE_PRIVATE).edit().putBoolean("routing_russia", which == 0).apply();
                    dialog.dismiss();
                    render();
                })
                .setNegativeButton("Отмена", null).show();
    }

    private void profileMenu(Profile profile) {
        boolean idle = Session.state == Session.IDLE;
        String[] actions = idle ? new String[]{"Посмотреть", "Переименовать", "Удалить"}
                : new String[]{"Посмотреть"};
        new AlertDialog.Builder(this).setTitle(profile.name).setItems(actions, (dialog, which) -> {
            if (which == 0) {
                showProfile(profile);
            } else if (which == 1) {
                rename(profile);
            } else {
                new AlertDialog.Builder(this).setMessage("Удалить конфигурацию «" + profile.name + "»?")
                        .setNegativeButton("Отмена", null)
                        .setPositiveButton("Удалить", (d, w) -> {
                            profiles.remove(profile);
                            if (profile.id.equals(selectedId)) {
                                selectedId = profiles.isEmpty() ? "" : profiles.get(0).id;
                            }
                            saveProfiles();
                            render();
                        }).show();
            }
        }).show();
    }

    private void showProfile(Profile profile) {
        TextView content = new TextView(this);
        content.setTextIsSelectable(true);
        content.setText(profile.input);
        content.setTextSize(14);
        content.setPadding(dp(20), dp(12), dp(20), dp(12));
        ScrollView scroll = new ScrollView(this);
        scroll.addView(content);
        new AlertDialog.Builder(this).setTitle(profile.name).setView(scroll)
                .setNegativeButton("Закрыть", null)
                .setPositiveButton("Копировать", (dialog, which) -> {
                    ClipboardManager clipboard = (ClipboardManager) getSystemService(CLIPBOARD_SERVICE);
                    ClipData data = ClipData.newPlainText("VPN конфигурация", profile.input);
                    if (android.os.Build.VERSION.SDK_INT >= 33) {
                        android.os.PersistableBundle extras = new android.os.PersistableBundle();
                        extras.putBoolean("android.content.extra.IS_SENSITIVE", true);
                        data.getDescription().setExtras(extras);
                    }
                    clipboard.setPrimaryClip(data);
                }).show();
    }

    private void rename(Profile profile) {
        EditText name = new EditText(this);
        name.setSingleLine(true);
        name.setText(profile.name);
        new AlertDialog.Builder(this).setTitle("Название конфигурации").setView(name)
                .setNegativeButton("Отмена", null)
                .setPositiveButton("Сохранить", (dialog, which) -> {
                    String value = name.getText().toString().trim();
                    if (!value.isEmpty()) {
                        profile.name = value;
                        saveProfiles();
                        render();
                    }
                }).show();
    }

    private void showAddDialog() {
        new AlertDialog.Builder(this).setTitle("Добавить конфигурацию")
                .setItems(new String[]{"Вставить текст", "Открыть файл"}, (dialog, which) -> {
                    if (which == 0) pasteProfile();
                    else startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT)
                            .addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"), OPEN_PROFILE);
                }).setNegativeButton("Отмена", null).show();
    }

    private void pasteProfile() {
        EditText input = new EditText(this);
        input.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE
                | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        input.setMinLines(4);
        input.setHint("VLESS-ссылка, Xray JSON или конфигурация AmneziaWG");
        new AlertDialog.Builder(this).setTitle("Новая конфигурация").setView(input)
                .setNegativeButton("Отмена", null)
                .setPositiveButton("Добавить", (dialog, which) -> addProfile(input.getText().toString()))
                .show();
    }

    private void addProfile(String value) {
        String input = value.trim();
        if (input.isEmpty() || input.getBytes(StandardCharsets.UTF_8).length > MAX_SIZE) {
            Toast.makeText(this, "Укажите профиль размером до 256 КБ", Toast.LENGTH_LONG).show();
            return;
        }
        try {
            boolean isAwg = input.startsWith("[Interface]");
            if (isAwg) Config.parse(new ByteArrayInputStream(input.getBytes(StandardCharsets.UTF_8)));
            else XrayProfile.config(input);
            String name = isAwg ? "AmneziaWG" : "Xray";
            if (input.startsWith("vless://")) {
                Uri uri = Uri.parse(input);
                if (uri.getFragment() != null && !uri.getFragment().trim().isEmpty()) name = uri.getFragment().trim();
                else if (uri.getHost() != null) name = uri.getHost();
            }
            Profile profile = new Profile(UUID.randomUUID().toString(), name, input);
            profiles.add(profile);
            selectedId = profile.id;
            saveProfiles();
            render();
        } catch (Exception error) {
            Toast.makeText(this, "Не удалось прочитать конфигурацию", Toast.LENGTH_LONG).show();
        }
    }

    private void toggle() {
        switch (Session.state) {
            case Session.XRAY -> {
                Session.report(Session.BUSY, "Отключение…");
                startService(new Intent(this, XrayService.class).setAction(XrayService.STOP));
            }
            case Session.AWG -> {
                TunnelHealth.stop(this);
                Session.report(Session.BUSY, "Отключение…");
                WORK.execute(() -> {
                    try {
                        awg.setState(AWG, Tunnel.State.DOWN, null);
                        Session.report(Session.IDLE, "Отключено");
                    } catch (Exception error) {
                        Session.report(Session.AWG, "Не удалось отключить AmneziaWG");
                    }
                });
            }
            case Session.IDLE -> {
                if (selected() == null) {
                    showAddDialog();
                    return;
                }
                Intent consent = VpnService.prepare(this);
                if (consent == null) connect();
                else startActivityForResult(consent, VPN_PERMISSION);
            }
        }
    }

    private void connect() {
        Profile profile = selected();
        if (profile == null) return;
        String input = profile.input;
        Session.report(Session.BUSY, "Запуск VPN…");
        if (!profile.isAwg()) {
            try {
                startForegroundService(new Intent(this, XrayService.class)
                        .putExtra("config", XrayProfile.config(input, bypassRussia())));
            } catch (Exception error) {
                Session.report(Session.IDLE, "Не удалось открыть профиль Xray.");
            }
        } else {
            WORK.execute(() -> {
                try {
                    Config config = Config.parse(new ByteArrayInputStream(input.getBytes(StandardCharsets.UTF_8)));
                    if (awg == null) awg = new GoBackend(getApplicationContext(), new NoopTunnelActionHandler());
                    if (awg.setState(AWG, Tunnel.State.UP, config) != Tunnel.State.UP) throw new IllegalStateException();
                    boolean defaultRoute = config.getPeers().stream().anyMatch(peer ->
                            peer.getAllowedIps().stream().anyMatch(ip -> ip.toString().equals("0.0.0.0/0")));
                    Session.report(Session.AWG, "Проверяем подключение…");
                    TunnelHealth.startAwg(getApplicationContext(), defaultRoute);
                } catch (Exception | LinkageError error) {
                    Session.report(Session.IDLE, "Не удалось запустить AmneziaWG. Проверьте профиль.");
                }
            });
        }
    }

    @Override protected void onActivityResult(int request, int result, Intent intent) {
        super.onActivityResult(request, result, intent);
        if (result != RESULT_OK) return;
        if (request == VPN_PERMISSION) {
            connect();
            return;
        }
        if (request != OPEN_PROFILE || intent == null || intent.getData() == null) return;
        try (InputStream stream = getContentResolver().openInputStream(intent.getData())) {
            if (stream == null) throw new IllegalArgumentException();
            ByteArrayOutputStream bytes = new ByteArrayOutputStream();
            byte[] buffer = new byte[8192];
            for (int count; (count = stream.read(buffer)) != -1;) {
                if (bytes.size() + count > MAX_SIZE) throw new IllegalArgumentException();
                bytes.write(buffer, 0, count);
            }
            addProfile(new String(bytes.toByteArray(), StandardCharsets.UTF_8));
        } catch (Exception error) {
            Toast.makeText(this, "Не удалось прочитать файл профиля", Toast.LENGTH_LONG).show();
        }
    }
}
