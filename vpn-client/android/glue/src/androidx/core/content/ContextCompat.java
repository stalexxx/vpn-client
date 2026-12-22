package androidx.core.content;

import android.content.Context;
import android.content.pm.PackageManager;
import android.os.Process;

/**
 * Minimal stand-in for the AndroidX class the ZXing scanner calls, so the app
 * does not need the whole AndroidX Core library. Delegates to the framework
 * permission check (available well below this app's minSdk 26).
 */
public final class ContextCompat {
    private ContextCompat() {
    }

    public static int checkSelfPermission(Context context, String permission) {
        return context.checkPermission(permission, Process.myPid(), Process.myUid()) == PackageManager.PERMISSION_GRANTED
                ? PackageManager.PERMISSION_GRANTED
                : PackageManager.PERMISSION_DENIED;
    }
}
