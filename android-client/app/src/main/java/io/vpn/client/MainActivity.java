package io.vpn.client;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Intent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.IntentFilter;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.Drawable;
import android.net.Uri;
import android.net.VpnService;
import android.util.Base64;
import android.os.Bundle;
import android.text.InputType;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.EditText;
import android.widget.ImageButton;
import android.widget.ImageView;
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
import com.google.zxing.integration.android.IntentIntegrator;
import com.google.zxing.integration.android.IntentResult;
import java.net.HttpURLConnection;
import java.net.URL;
import org.json.JSONArray;
import org.json.JSONObject;
import org.amnezia.awg.config.Config;

public final class MainActivity extends Activity {
    private static final int VPN_PERMISSION = 1, OPEN_PROFILE = 2, MAX_SIZE = 256 * 1024;
    private static final int BG = Color.rgb(10, 17, 23), CARD = Color.rgb(24, 35, 43);
    private static final int TEXT = Color.rgb(239, 246, 241), MUTED = Color.rgb(152, 171, 169);
    private static final int ACCENT = Color.rgb(167, 235, 190);
    private static final ExecutorService IMPORT_WORK = Executors.newSingleThreadExecutor();
    private static final class Profile {
        String id, name, input, source = "", sourceKey = "";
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
    private ImageButton toggle;
    private Button add;
    private boolean awaitingAwgState;
    private final Runnable refresh = this::render;
    private final BroadcastReceiver awgState = new BroadcastReceiver() {
        @Override public void onReceive(Context context, Intent intent) {
            int state = intent.getIntExtra("state", Session.IDLE);
            int health = intent.getIntExtra("health", Session.CHECKING);
            int statusRes = intent.getIntExtra("statusRes", 0);
            String[] statusArgs = intent.getStringArrayExtra("statusArgs");
            if (statusRes == 0) return;
            if (Session.switching || Session.desiredEngine == Session.XRAY) return;
            if (Session.desiredEngine == Session.IDLE) {
                if (state == Session.AWG && Session.state == Session.IDLE
                        && awaitingAwgState && hasOwnedVpn()) {
                    Session.desiredEngine = Session.AWG;
                } else if (!(state == Session.IDLE && Session.state == Session.BUSY)) {
                    return;
                }
            }
            awaitingAwgState = false;
            if (state == Session.IDLE) Session.desiredEngine = Session.IDLE;
            Session.health = health;
            Session.report(state, statusRes, statusArgs);
            Session.health = health;
            render();
        }
    };

    @Override protected void attachBaseContext(Context base) {
        super.attachBaseContext(Locales.wrap(base));
    }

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
        IntentFilter stateFilter = new IntentFilter(Session.ACTION_STATE);
        if (android.os.Build.VERSION.SDK_INT >= 33) registerReceiver(awgState, stateFilter, Context.RECEIVER_NOT_EXPORTED);
        else registerReceiver(awgState, stateFilter);

        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(dp(24), dp(16), dp(24), 0);
        root.setBackgroundColor(BG);
        root.setFitsSystemWindows(true);

        LinearLayout header = new LinearLayout(this);
        header.setGravity(Gravity.CENTER_VERTICAL);
        ImageButton settings = new ImageButton(this);
        settings.setImageResource(R.drawable.ic_settings);
        settings.setPadding(dp(10), dp(10), dp(10), dp(10));
        settings.setScaleType(ImageView.ScaleType.FIT_CENTER);
        settings.setBackground(shape(CARD, 14));
        settings.setContentDescription(getString(R.string.settings_open));
        settings.setOnClickListener(v -> showSettings());
        header.addView(settings, new LinearLayout.LayoutParams(dp(44), dp(44)));
        TextView brand = label("VPN", 25, TEXT, true);
        brand.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout.LayoutParams brandParams = new LinearLayout.LayoutParams(0, dp(50), 1);
        brandParams.leftMargin = dp(12);
        header.addView(brand, brandParams);
        add = new Button(this);
        add.setText(R.string.add_profile);
        add.setTextSize(12);
        add.setTextColor(ACCENT);
        add.setAllCaps(false);
        add.setBackground(shape(CARD, 20));
        add.setOnClickListener(v -> showAddDialog());
        header.addView(add, new LinearLayout.LayoutParams(dp(125), dp(44)));
        root.addView(header);
        LinearLayout hero = new LinearLayout(this);
        hero.setOrientation(LinearLayout.VERTICAL);
        hero.setGravity(Gravity.CENTER);
        LinearLayout.LayoutParams heroParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, dp(210));
        heroParams.topMargin = dp(4);
        root.addView(hero, heroParams);

        status = label("", 15, MUTED, false);
        status.setGravity(Gravity.CENTER);
        status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        hero.addView(status);

        toggle = new ImageButton(this);
        toggle.setPadding(dp(34), dp(34), dp(34), dp(34));
        toggle.setScaleType(ImageView.ScaleType.FIT_CENTER);
        toggle.setOnClickListener(v -> toggle());
        LinearLayout.LayoutParams buttonParams = new LinearLayout.LayoutParams(dp(108), dp(108));
        buttonParams.topMargin = dp(10);
        hero.addView(toggle, buttonParams);

        actionLabel = label("", 19, TEXT, true);
        actionLabel.setGravity(Gravity.CENTER);
        LinearLayout.LayoutParams actionParams = new LinearLayout.LayoutParams(-1, -2);
        actionParams.topMargin = dp(8);
        hero.addView(actionLabel, actionParams);
        selectedLabel = label("", 14, MUTED, false);
        selectedLabel.setGravity(Gravity.CENTER);
        LinearLayout.LayoutParams selectedParams = new LinearLayout.LayoutParams(-1, -2);
        selectedParams.topMargin = dp(3);
        hero.addView(selectedLabel, selectedParams);

        TextView heading = label(getString(R.string.configurations_heading), 19, TEXT, true);
        LinearLayout.LayoutParams headingParams = new LinearLayout.LayoutParams(-1, -2);
        headingParams.bottomMargin = dp(12);
        root.addView(heading, headingParams);

        ScrollView scroll = new ScrollView(this);
        scroll.setFillViewport(false);
        list = new LinearLayout(this);
        list.setOrientation(LinearLayout.VERTICAL);
        scroll.addView(list);
        root.addView(scroll, new LinearLayout.LayoutParams(-1, 0, 1));
        setContentView(root);
        render();
        if (savedState == null) importIntent(getIntent());
    }

    @Override protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        importIntent(intent);
    }

    private void importIntent(Intent intent) {
        if (intent == null) return;
        String input = null;
        if (Intent.ACTION_VIEW.equals(intent.getAction()) && intent.getData() != null) {
            input = intent.getData().toString();
        } else if (Intent.ACTION_SEND.equals(intent.getAction())) {
            input = intent.getStringExtra(Intent.EXTRA_TEXT);
        }
        if (input != null) {
            if (Session.state == Session.IDLE) addProfile(input);
            else Toast.makeText(this, R.string.add_blocked, Toast.LENGTH_LONG).show();
        }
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
                Profile profile = new Profile(entry.getString("id"), entry.getString("name"), entry.getString("input"));
                profile.source = entry.optString("source", "");
                profile.sourceKey = entry.optString("sourceKey", "");
                profiles.add(profile);
            }
        } catch (Exception error) {
            Toast.makeText(this, R.string.profiles_load_failed, Toast.LENGTH_LONG).show();
        }
    }

    private void saveProfiles() {
        JSONArray array = new JSONArray();
        try {
            for (Profile profile : profiles) {
                array.put(new JSONObject().put("id", profile.id).put("name", profile.name)
                        .put("input", profile.input).put("source", profile.source).put("sourceKey", profile.sourceKey));
            }
        } catch (Exception error) {
            Toast.makeText(this, R.string.profiles_save_failed, Toast.LENGTH_LONG).show();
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
        awaitingAwgState = Session.desiredEngine == Session.IDLE && Session.state == Session.IDLE;
        sendBroadcast(new Intent(Session.ACTION_QUERY).setPackage(getPackageName()));
        render();
    }

    @Override protected void onPause() {
        if (Session.listener == refresh) Session.listener = null;
        super.onPause();
    }

    @Override protected void onDestroy() {
        unregisterReceiver(awgState);
        super.onDestroy();
    }

    private boolean hasOwnedVpn() {
        android.net.ConnectivityManager manager = getSystemService(android.net.ConnectivityManager.class);
        for (android.net.Network network : manager.getAllNetworks()) {
            android.net.NetworkCapabilities capabilities = manager.getNetworkCapabilities(network);
            if (capabilities != null && capabilities.hasTransport(android.net.NetworkCapabilities.TRANSPORT_VPN)
                    && (android.os.Build.VERSION.SDK_INT < 29
                    || capabilities.getOwnerUid() == android.os.Process.myUid())) return true;
        }
        return false;
    }

    private void render() {
        if (status == null) return;
        selectedId = getPreferences(MODE_PRIVATE).getString("selected", selectedId);
        int state = Session.state;
        boolean connected = state == Session.XRAY || state == Session.AWG;
        boolean idle = state == Session.IDLE;
        Profile current = selected();
        status.setText(Session.statusText(this));
        boolean verified = connected && Session.health == Session.HEALTHY;
        status.setTextColor(verified ? ACCENT : Session.health == Session.FAILED && connected
                ? Color.rgb(255, 166, 146) : MUTED);
        Drawable icon = getDrawable(io.vpn.client.R.drawable.ic_power).mutate();
        icon.setTint(verified ? BG : ACCENT);
        toggle.setImageDrawable(icon);
        toggle.setBackground(shape(verified ? ACCENT : CARD, 100));
        toggle.setContentDescription(getString(connected ? R.string.toggle_disconnect : R.string.toggle_connect));
        toggle.setEnabled(state != Session.BUSY);
        actionLabel.setText(getString(connected
                ? Session.health == Session.HEALTHY ? R.string.status_connected
                    : Session.health == Session.CHECKING ? R.string.status_checking : R.string.status_unverified
                : state == Session.BUSY ? R.string.status_wait : R.string.action_connect));
        selectedLabel.setText(current == null ? getString(R.string.select_profile) : current.name);
        add.setEnabled(idle);
        add.setAlpha(idle ? 1f : 0.45f);
        list.removeAllViews();
        if (profiles.isEmpty()) {
            TextView empty = label(getString(R.string.empty_profiles), 14, MUTED, false);
            empty.setPadding(dp(16), dp(20), dp(16), dp(20));
            empty.setBackground(shape(CARD, 16));
            list.addView(empty);
            return;
        }
        java.util.LinkedHashMap<String, ArrayList<Profile>> groups = new java.util.LinkedHashMap<>();
        for (Profile profile : profiles) {
            ArrayList<Profile> group = groups.get(profile.source);
            if (group == null) {
                group = new ArrayList<>();
                groups.put(profile.source, group);
            }
            group.add(profile);
        }
        if (groups.containsKey("")) renderGroup("", groups.remove(""), idle, state);
        for (java.util.Map.Entry<String, ArrayList<Profile>> group : groups.entrySet()) {
            renderGroup(group.getKey(), group.getValue(), idle, state);
        }
    }

    private void renderGroup(String source, ArrayList<Profile> group, boolean idle, int state) {
        String key = "collapsed_group_" + UUID.nameUUIDFromBytes(source.getBytes(StandardCharsets.UTF_8));
        boolean collapsed = getPreferences(MODE_PRIVATE).getBoolean(key, false);
        String title;
        if (source.isEmpty()) title = getString(R.string.group_local);
        else {
            String host = Uri.parse(source).getHost();
            JSONArray saved = subscriptions();
            int index = 0;
            for (int i = 0; i < saved.length(); i++) if (source.equals(saved.optString(i))) { index = i + 1; break; }
            String name = host == null ? getString(R.string.server_unknown) : host;
            title = index > 0
                    ? getResources().getQuantityString(R.plurals.subscription_group, index, name, index)
                    : getString(R.string.subscription_group_plain, name);
        }
        boolean containsSelected = false;
        for (Profile profile : group) if (profile.id.equals(selectedId)) containsSelected = true;
        TextView header = label((collapsed ? "▸  " : "▾  ") + title + "  ·  " + group.size()
                + (collapsed && containsSelected ? "  ✓" : ""), 14, TEXT, true);
        header.setSingleLine(true);
        header.setEllipsize(android.text.TextUtils.TruncateAt.END);
        header.setGravity(Gravity.CENTER_VERTICAL);
        header.setPadding(dp(12), 0, dp(12), 0);
        header.setBackground(shape(Color.rgb(17, 28, 35), 12));
        header.setContentDescription(getString(collapsed ? R.string.group_expand : R.string.group_collapse, title));
        header.setOnClickListener(v -> {
            getPreferences(MODE_PRIVATE).edit().putBoolean(key, !collapsed).apply();
            render();
        });
        LinearLayout.LayoutParams headerParams = new LinearLayout.LayoutParams(-1, dp(44));
        headerParams.bottomMargin = dp(8);
        list.addView(header, headerParams);
        if (collapsed) return;
        for (Profile profile : group) {
            boolean active = profile.id.equals(selectedId);
            SwipeRow row = new SwipeRow(this);
            if (idle) row.setOnSwipe(() -> confirmDelete(profile));
            row.setGravity(Gravity.CENTER_VERTICAL);
            row.setPadding(dp(16), dp(12), dp(12), dp(12));
            row.setBackground(shape(CARD, 16));
            LinearLayout details = new LinearLayout(this);
            details.setOrientation(LinearLayout.VERTICAL);
            TextView name = label(profile.name, 16, TEXT, true);
            name.setSingleLine(true);
            details.addView(name);
            TextView protocol = label(getString(profile.isAwg()
                    ? (profile.source.isEmpty() ? R.string.protocol_awg : R.string.protocol_awg_subscription)
                    : (profile.source.isEmpty() ? R.string.protocol_xray : R.string.protocol_xray_subscription)),
                    13, MUTED, false);
            details.addView(protocol);
            row.addView(details, new LinearLayout.LayoutParams(0, -2, 1));
            TextView marker = label(active ? "✓" : "○", 21, active ? ACCENT : MUTED, false);
            marker.setPadding(dp(12), 0, dp(12), 0);
            row.addView(marker);
            row.setAlpha(state == Session.BUSY && !active ? 0.5f : 1f);
            row.setOnClickListener(v -> {
                if (Session.state == Session.BUSY || profile.id.equals(selectedId)) return;
                if (Session.state == Session.IDLE) {
                    selectedId = profile.id;
                    saveProfiles();
                    render();
                } else {
                    switchProfile(profile);
                }
            });
            TextView menu = label("⋮", 26, MUTED, false);
            menu.setGravity(Gravity.CENTER);
            menu.setContentDescription(getString(R.string.profile_actions, profile.name));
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

    private void showSettings() {
        String routing = getString(bypassRussia() ? R.string.routing_direct : R.string.routing_all);
        new AlertDialog.Builder(this).setTitle(R.string.settings_title)
                .setItems(new String[]{
                        getString(R.string.settings_language, getString(Locales.label(Locales.get(this)))),
                        getString(R.string.settings_routing, routing),
                        getString(R.string.settings_subscriptions),
                        getString(R.string.settings_tile)}, (dialog, which) -> {
                    if (which == 3) {
                        addQuickTile();
                    } else if (which == 2) {
                        showSubscriptions();
                    } else if (which == 0) {
                        showLanguage();
                    } else if (Session.state == Session.IDLE) {
                        showRouting();
                    } else {
                        new AlertDialog.Builder(this).setTitle(R.string.routing_title)
                                .setMessage(R.string.routing_locked)
                                .setPositiveButton(R.string.got_it, null).show();
                    }
                }).setNegativeButton(R.string.close, null).show();
    }

    private void showLanguage() {
        String current = Locales.get(this);
        int checked = Locales.RUSSIAN.equals(current) ? 1 : Locales.SYSTEM.equals(current) ? 2 : 0;
        new AlertDialog.Builder(this).setTitle(R.string.language_title)
                .setSingleChoiceItems(new String[]{getString(R.string.language_en),
                        getString(R.string.language_ru), getString(R.string.language_system)}, checked,
                        (dialog, which) -> {
                            dialog.dismiss();
                            String code = which == 1 ? Locales.RUSSIAN
                                    : which == 2 ? Locales.SYSTEM : Locales.ENGLISH;
                            if (code.equals(Locales.get(this))) return;
                            Locales.persist(this, code);
                            recreate();
                        })
                .setNegativeButton(R.string.cancel, null).show();
    }

    private void addQuickTile() {
        if (android.os.Build.VERSION.SDK_INT >= 33) {
            android.app.StatusBarManager manager = getSystemService(android.app.StatusBarManager.class);
            manager.requestAddTileService(new android.content.ComponentName(this, VpnTileService.class), "VPN",
                    android.graphics.drawable.Icon.createWithResource(this, R.drawable.ic_tile_vpn),
                    getMainExecutor(), result -> {
                        if (result != android.app.StatusBarManager.TILE_ADD_REQUEST_RESULT_TILE_ADDED
                                && result != android.app.StatusBarManager.TILE_ADD_REQUEST_RESULT_TILE_ALREADY_ADDED) {
                            Toast.makeText(this, R.string.tile_add_failed, Toast.LENGTH_LONG).show();
                        }
                    });
        } else {
            Toast.makeText(this, R.string.tile_add_manual, Toast.LENGTH_LONG).show();
        }
    }

    private void showRouting() {
        String[] options = {getString(R.string.routing_direct_option), getString(R.string.routing_all)};
        new AlertDialog.Builder(this).setTitle(R.string.routing_title)
                .setSingleChoiceItems(options, bypassRussia() ? 0 : 1, (dialog, which) -> {
                    getPreferences(MODE_PRIVATE).edit().putBoolean("routing_russia", which == 0).apply();
                    dialog.dismiss();
                    render();
                })
                .setNegativeButton(R.string.cancel, null).show();
    }

    private void profileMenu(Profile profile) {
        boolean idle = Session.state == Session.IDLE;
        String[] actions = idle ? new String[]{getString(R.string.view), getString(R.string.rename), getString(R.string.delete)}
                : new String[]{getString(R.string.view)};
        new AlertDialog.Builder(this).setTitle(profile.name).setItems(actions, (dialog, which) -> {
            if (which == 0) {
                showProfile(profile);
            } else if (which == 1) {
                rename(profile);
            } else {
                confirmDelete(profile);
            }
        }).show();
    }

    private void confirmDelete(Profile profile) {
        if (Session.state != Session.IDLE) return;
        new AlertDialog.Builder(this).setMessage(getString(R.string.delete_profile, profile.name))
                .setNegativeButton(R.string.cancel, null)
                .setPositiveButton(R.string.delete, (dialog, which) -> {
                    if (Session.state != Session.IDLE) return;
                    profiles.remove(profile);
                    if (profile.id.equals(selectedId)) {
                        selectedId = profiles.isEmpty() ? "" : profiles.get(0).id;
                    }
                    saveProfiles();
                    render();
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
                .setNegativeButton(R.string.close, null)
                .setPositiveButton(R.string.copy, (dialog, which) -> {
                    ClipboardManager clipboard = (ClipboardManager) getSystemService(CLIPBOARD_SERVICE);
                    ClipData data = ClipData.newPlainText(getString(R.string.clip_label), profile.input);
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
        new AlertDialog.Builder(this).setTitle(R.string.rename_title).setView(name)
                .setNegativeButton(R.string.cancel, null)
                .setPositiveButton(R.string.save, (dialog, which) -> {
                    String value = name.getText().toString().trim();
                    if (!value.isEmpty()) {
                        profile.name = value;
                        saveProfiles();
                        render();
                    }
                }).show();
    }

    private void showAddDialog() {
        new AlertDialog.Builder(this).setTitle(R.string.add_title)
                .setItems(new String[]{getString(R.string.add_paste), getString(R.string.add_scan),
                        getString(R.string.add_file), getString(R.string.add_subscription)}, (dialog, which) -> {
                    if (which == 0) {
                        pasteProfile();
                    } else if (which == 1) {
                        IntentIntegrator scanner = new IntentIntegrator(this);
                        scanner.setDesiredBarcodeFormats(IntentIntegrator.QR_CODE);
                        scanner.setPrompt(getString(R.string.scan_prompt));
                        scanner.setBeepEnabled(false);
                        scanner.setOrientationLocked(false);
                        scanner.initiateScan();
                    } else if (which == 2) {
                        startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT)
                                .addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"), OPEN_PROFILE);
                    } else {
                        pasteSubscription();
                    }
                }).setNegativeButton(R.string.cancel, null).show();
    }

    private void pasteProfile() {
        EditText input = new EditText(this);
        input.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE
                | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        input.setMinLines(4);
        input.setHint(R.string.profile_hint);
        new AlertDialog.Builder(this).setTitle(R.string.new_profile_title).setView(input)
                .setNegativeButton(R.string.cancel, null)
                .setPositiveButton(R.string.add, (dialog, which) -> addProfile(input.getText().toString()))
                .show();
    }

    private void addProfile(String value) {
        String input = value.trim();
        if (input.startsWith("https://") || input.startsWith("http://")) {
            downloadSubscription(input);
            return;
        }
        importProfiles(input);
    }

    private void pasteSubscription() {
        EditText input = new EditText(this);
        input.setSingleLine(true);
        input.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI);
        input.setHint(R.string.subscription_hint);
        new AlertDialog.Builder(this).setTitle(R.string.add_subscription).setView(input)
                .setNegativeButton(R.string.cancel, null).setPositiveButton(R.string.add, (dialog, which) -> {
                    String address = input.getText().toString().trim();
                    if (address.startsWith("https://") || address.startsWith("http://")) downloadSubscription(address);
                    else Toast.makeText(this, R.string.invalid_subscription_url, Toast.LENGTH_LONG).show();
                }).show();
    }

    private JSONArray subscriptions() {
        try { return new JSONArray(getPreferences(MODE_PRIVATE).getString("subscriptions", "[]")); }
        catch (Exception error) { return new JSONArray(); }
    }

    private void showSubscriptions() {
        JSONArray saved = subscriptions();
        if (saved.length() == 0) {
            new AlertDialog.Builder(this).setTitle(R.string.subscriptions_title).setMessage(R.string.subscriptions_empty)
                    .setPositiveButton(R.string.add, (d, w) -> pasteSubscription())
                    .setNegativeButton(R.string.close, null).show();
            return;
        }
        String[] names = new String[saved.length()];
        for (int i = 0; i < saved.length(); i++) {
            Uri uri = Uri.parse(saved.optString(i));
            String name = uri.getHost() == null ? getString(R.string.subscription_unnamed) : uri.getHost();
            names[i] = getResources().getQuantityString(R.plurals.subscription_entry, i + 1, name, i + 1);
        }
        new AlertDialog.Builder(this).setTitle(R.string.subscriptions_title).setItems(names, (d, which) -> {
            String address = saved.optString(which);
            new AlertDialog.Builder(this).setTitle(names[which])
                    .setItems(new String[]{getString(R.string.refresh), getString(R.string.delete_subscription)}, (dialog, action) -> {
                        if (Session.state != Session.IDLE) {
                            Toast.makeText(this, R.string.subscription_locked, Toast.LENGTH_LONG).show();
                        } else if (action == 0) downloadSubscription(address);
                        else new AlertDialog.Builder(this).setMessage(R.string.delete_subscription_message)
                                .setNegativeButton(R.string.cancel, null).setPositiveButton(R.string.delete, (x, y) -> {
                                    if (Session.state != Session.IDLE) return;
                                    profiles.removeIf(profile -> address.equals(profile.source));
                                    JSONArray remaining = new JSONArray();
                                    for (int i = 0; i < saved.length(); i++)
                                        if (!address.equals(saved.optString(i))) remaining.put(saved.optString(i));
                                    getPreferences(MODE_PRIVATE).edit().putString("subscriptions", remaining.toString()).apply();
                                    if (selected() == null) selectedId = profiles.isEmpty() ? "" : profiles.get(0).id;
                                    saveProfiles(); render();
                                }).show();
                    }).setNegativeButton(R.string.cancel, null).show();
        }).setPositiveButton(R.string.add, (d, w) -> pasteSubscription())
                .setNegativeButton(R.string.close, null).show();
    }

    private void applySubscription(String address, String content) {
        try {
            ArrayList<Profile> incoming = new ArrayList<>();
            java.util.HashSet<String> keys = new java.util.HashSet<>();
            int unsupported = 0;
            String data = content.trim();
            JSONArray entries = null;
            if (data.startsWith("{")) entries = new JSONObject(data).optJSONArray("profiles");
            else if (data.startsWith("[") && !data.startsWith("[Interface]")) entries = new JSONArray(data);
            if (entries != null) {
                for (int i = 0; i < entries.length(); i++) {
                    Object item = entries.get(i);
                    JSONObject object = item instanceof JSONObject ? (JSONObject) item : null;
                    String input = object == null ? entries.getString(i) : object.getString("input");
                    if (unsupportedSubscriptionLink(input)) { unsupported++; continue; }
                    Profile profile = parseProfile(input.trim());
                    if (object != null && !object.optString("name").trim().isEmpty()) profile.name = object.optString("name").trim();
                    addSubscriptionProfile(incoming, keys, profile, object == null ? "" : object.optString("id", "").trim());
                }
            } else {
                String[] text = data.startsWith("{") || data.startsWith("[Interface]")
                        ? new String[]{data} : data.split("\r?\n");
                for (String entry : text) {
                    if (entry.trim().isEmpty() || entry.trim().startsWith("#")) continue;
                    if (unsupportedSubscriptionLink(entry)) { unsupported++; continue; }
                    addSubscriptionProfile(incoming, keys, parseProfile(entry.trim()), "");
                }
            }
            if (incoming.isEmpty()) throw new IllegalArgumentException();
            for (Profile profile : incoming) {
                profile.source = address;
                for (Profile old : profiles) if (address.equals(old.source) && profile.sourceKey.equals(old.sourceKey)) {
                    profile.id = old.id; break;
                }
            }
            profiles.removeIf(profile -> address.equals(profile.source));
            profiles.addAll(incoming);
            if (selected() == null) selectedId = incoming.get(0).id;
            JSONArray saved = subscriptions();
            boolean found = false;
            for (int i = 0; i < saved.length(); i++) if (address.equals(saved.optString(i))) found = true;
            if (!found) saved.put(address);
            getPreferences(MODE_PRIVATE).edit().putString("subscriptions", saved.toString()).apply();
            saveProfiles(); render();
            String message = getResources().getQuantityString(
                    R.plurals.subscription_updated, incoming.size(), incoming.size());
            if (unsupported > 0) message += " " + getString(R.string.subscription_unsupported_skipped, unsupported);
            Toast.makeText(this, message, Toast.LENGTH_LONG).show();
        } catch (Exception error) {
            Toast.makeText(this, R.string.subscription_invalid, Toast.LENGTH_LONG).show();
        }
    }

    private boolean unsupportedSubscriptionLink(String input) {
        String value = input.trim();
        int separator = value.indexOf("://");
        if (separator < 0) return false;
        String scheme = value.substring(0, separator);
        return scheme.matches("[A-Za-z][A-Za-z0-9+.-]*")
                && !scheme.equalsIgnoreCase("vless") && !scheme.equalsIgnoreCase("awg");
    }

    private void addSubscriptionProfile(ArrayList<Profile> list, java.util.Set<String> keys, Profile profile, String key) {
        profile.sourceKey = key.isEmpty() ? UUID.nameUUIDFromBytes(profile.input.getBytes(StandardCharsets.UTF_8)).toString() : key;
        if (!keys.add(profile.sourceKey)) throw new IllegalArgumentException();
        list.add(profile);
    }

    private void downloadSubscription(String address) {
        Toast.makeText(this, R.string.loading_link, Toast.LENGTH_SHORT).show();
        IMPORT_WORK.execute(() -> {
            try {
                URL url = new URL(address);
                HttpURLConnection connection = (HttpURLConnection) url.openConnection();
                connection.setConnectTimeout(10000);
                connection.setReadTimeout(10000);
                connection.setInstanceFollowRedirects(true);
                String result;
                try {
                    if (connection.getResponseCode() != 200) throw new java.io.IOException();
                    try (InputStream stream = connection.getInputStream()) {
                        result = readProfileText(stream);
                    }
                } finally {
                    connection.disconnect();
                }
                String imported = result.trim();
                if (!imported.startsWith("vless://") && !imported.startsWith("awg://")
                        && !imported.startsWith("{") && !imported.startsWith("[")) {
                    try {
                        byte[] decoded = Base64.decode(imported, Base64.DEFAULT);
                        if (decoded.length > MAX_SIZE) throw new IllegalArgumentException();
                        imported = new String(decoded, StandardCharsets.UTF_8).trim();
                    } catch (IllegalArgumentException error) {
                        byte[] decoded = Base64.decode(imported, Base64.URL_SAFE | Base64.NO_WRAP);
                        if (decoded.length > MAX_SIZE) throw new IllegalArgumentException();
                        imported = new String(decoded, StandardCharsets.UTF_8).trim();
                    }
                }
                String content = imported;
                runOnUiThread(() -> {
                    if (isFinishing() || isDestroyed()) return;
                    if (Session.state == Session.IDLE) applySubscription(address, content);
                    else Toast.makeText(this, R.string.add_blocked, Toast.LENGTH_LONG).show();
                });
            } catch (Exception error) {
                runOnUiThread(() -> {
                    if (!isFinishing() && !isDestroyed())
                        Toast.makeText(this, R.string.load_failed, Toast.LENGTH_LONG).show();
                });
            }
        });
    }

    private String readProfileText(InputStream stream) throws Exception {
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        byte[] buffer = new byte[8192];
        for (int count; (count = stream.read(buffer)) != -1;) {
            if (bytes.size() + count > MAX_SIZE) throw new IllegalArgumentException();
            bytes.write(buffer, 0, count);
        }
        return new String(bytes.toByteArray(), StandardCharsets.UTF_8);
    }

    private void importProfiles(String value) {
        String input = value.trim();
        if (input.isEmpty() || input.getBytes(StandardCharsets.UTF_8).length > MAX_SIZE) {
            Toast.makeText(this, R.string.profile_too_large, Toast.LENGTH_LONG).show();
            return;
        }
        String[] entries = input.startsWith("{") || input.startsWith("[Interface]")
                ? new String[]{input} : input.split("\r?\n");
        int added = 0;
        int skipped = 0;
        for (String entry : entries) {
            try {
                Profile profile = parseProfile(entry.trim());
                boolean exists = false;
                for (Profile saved : profiles) {
                    if (saved.input.equals(profile.input)) { exists = true; break; }
                }
                if (exists) {
                    skipped++;
                } else {
                    profiles.add(profile);
                    selectedId = profile.id;
                    added++;
                }
            } catch (Exception error) {
                skipped++;
            }
        }
        if (added > 0) {
            saveProfiles();
            render();
            Toast.makeText(this, skipped > 0
                    ? getResources().getQuantityString(R.plurals.profiles_imported_skipped, added, added, skipped)
                    : getResources().getQuantityString(R.plurals.profiles_imported, added, added),
                    Toast.LENGTH_LONG).show();
        } else {
            Toast.makeText(this, R.string.profiles_none_new, Toast.LENGTH_LONG).show();
        }
    }

    private Profile parseProfile(String input) throws Exception {
        String name = "Xray";
        if (input.startsWith("awg://")) {
            Uri uri = Uri.parse(input);
            String encoded = uri.getQueryParameter("c");
            if (encoded == null) throw new IllegalArgumentException();
            byte[] decoded = Base64.decode(encoded, Base64.URL_SAFE | Base64.NO_WRAP);
            if (decoded.length > MAX_SIZE) throw new IllegalArgumentException();
            name = uri.getFragment() == null || uri.getFragment().trim().isEmpty()
                    ? "AmneziaWG" : uri.getFragment().trim();
            input = new String(decoded, StandardCharsets.UTF_8).trim();
        }
        boolean isAwg = input.startsWith("[Interface]");
        if (isAwg) {
            Config.parse(new ByteArrayInputStream(input.getBytes(StandardCharsets.UTF_8)));
            if ("Xray".equals(name)) name = "AmneziaWG";
        } else {
            XrayProfile.config(input);
            if (input.startsWith("vless://")) {
                Uri uri = Uri.parse(input);
                if (uri.getFragment() != null && !uri.getFragment().trim().isEmpty()) name = uri.getFragment().trim();
                else if (uri.getHost() != null) name = uri.getHost();
            }
        }
        return new Profile(UUID.randomUUID().toString(), name, input);
    }

    private void switchProfile(Profile next) {
        Profile old = selected();
        if (old == null || Session.switching) return;
        int previous = Session.state;
        int target = next.isAwg() ? Session.AWG : Session.XRAY;
        try {
            String nextConfig = next.isAwg() ? next.input : XrayProfile.config(next.input, bypassRussia());
            String oldConfig = old.isAwg() ? old.input : XrayProfile.config(old.input, bypassRussia());
            ProfileSwitcher.start(this, next.id, nextConfig, target, oldConfig, previous);
        } catch (Exception error) {
            Toast.makeText(this, R.string.open_failed, Toast.LENGTH_LONG).show();
        }
    }

    private void toggle() {
        switch (Session.state) {
            case Session.XRAY -> {
                Session.desiredEngine = Session.IDLE;
                Session.report(Session.BUSY, R.string.status_disconnecting);
                startService(new Intent(this, XrayService.class).setAction(XrayService.STOP));
            }
            case Session.AWG -> {
                Session.desiredEngine = Session.IDLE;
                Session.report(Session.BUSY, R.string.status_disconnecting);
                startService(new Intent(this, AwgService.class).setAction(AwgService.STOP));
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
        Session.desiredEngine = profile.isAwg() ? Session.AWG : Session.XRAY;
        Session.report(Session.BUSY, R.string.status_starting);
        if (!profile.isAwg()) {
            try {
                startForegroundService(new Intent(this, XrayService.class).setAction(XrayService.START)
                        .putExtra("config", XrayProfile.config(input, bypassRussia())));
            } catch (Exception error) {
                Session.desiredEngine = Session.IDLE;
                Session.report(Session.IDLE, R.string.error_xray_open);
            }
        } else {
            try {
                startForegroundService(new Intent(this, AwgService.class).setAction(AwgService.START).putExtra("config", input));
            } catch (Exception error) {
                Session.desiredEngine = Session.IDLE;
                Session.report(Session.IDLE, R.string.error_awg_launch);
            }
        }
    }

    @Override protected void onActivityResult(int request, int result, Intent intent) {
        super.onActivityResult(request, result, intent);
        IntentResult scan = IntentIntegrator.parseActivityResult(request, result, intent);
        if (scan != null) {
            if (scan.getContents() != null && Session.state == Session.IDLE) addProfile(scan.getContents());
            return;
        }
        if (result != RESULT_OK) return;
        if (request == VPN_PERMISSION) {
            connect();
            return;
        }
        if (request != OPEN_PROFILE || intent == null || intent.getData() == null) return;
        try (InputStream stream = getContentResolver().openInputStream(intent.getData())) {
            if (stream == null) throw new IllegalArgumentException();
            addProfile(readProfileText(stream));
        } catch (Exception error) {
            Toast.makeText(this, R.string.file_read_failed, Toast.LENGTH_LONG).show();
        }
    }
}
