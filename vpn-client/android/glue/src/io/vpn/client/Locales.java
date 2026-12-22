package io.vpn.client;

import android.content.Context;
import android.content.SharedPreferences;
import android.content.res.Configuration;
import android.content.res.Resources;
import java.util.Locale;

/** The single place that decides which language the app renders its resources in. */
final class Locales {
    static final String ENGLISH = "en", RUSSIAN = "ru", SYSTEM = "system";
    private static final String PREFS = "settings", KEY = "locale";

    private Locales() {}

    static String get(Context context) {
        String value = prefs(context).getString(KEY, ENGLISH);
        return RUSSIAN.equals(value) || SYSTEM.equals(value) ? value : ENGLISH;
    }

    static int label(String code) {
        if (RUSSIAN.equals(code)) return R.string.language_ru;
        if (SYSTEM.equals(code)) return R.string.language_system;
        return R.string.language_en;
    }

    /**
     * Returns a context whose resources use the stored language. {@code SYSTEM} keeps the base
     * context untouched so the Android per-app locale (API 33+) stays in charge.
     */
    static Context wrap(Context base) {
        String code = get(base);
        if (SYSTEM.equals(code)) return base;
        Configuration configuration = new Configuration(base.getResources().getConfiguration());
        configuration.setLocale(new Locale(code));
        return base.createConfigurationContext(configuration);
    }

    static void persist(Context context, String code) {
        prefs(context).edit().putString(KEY, code).apply();
    }

    /** Resolves with the current language, also for long-lived contexts such as services. */
    static String getString(Context context, int id, Object... args) {
        Resources resources = wrap(context).getResources();
        return args.length == 0 ? resources.getString(id) : resources.getString(id, args);
    }

    private static SharedPreferences prefs(Context context) {
        return context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
    }
}
