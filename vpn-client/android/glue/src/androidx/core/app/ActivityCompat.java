package androidx.core.app;

import android.app.Activity;

/**
 * Minimal stand-in for the AndroidX class the ZXing scanner calls, so the app
 * does not need the whole AndroidX Core library. Delegates to the framework
 * permission request (available well below this app's minSdk 26).
 */
public final class ActivityCompat {
    private ActivityCompat() {
    }

    public static void requestPermissions(Activity activity, String[] permissions, int requestCode) {
        activity.requestPermissions(permissions, requestCode);
    }
}
