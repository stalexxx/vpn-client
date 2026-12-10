package io.vpn.client;

import android.content.Context;
import android.content.Intent;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.ResultReceiver;
import android.widget.Toast;

final class ProfileSwitcher {
    private static final Handler MAIN = new Handler(Looper.getMainLooper());

    static void start(Context context, String id, String config, int target,
                      String oldConfig, int previous) {
        Context app = context.getApplicationContext();
        Session.switching = true;
        Session.desiredEngine = target;
        Session.report(Session.BUSY, "Переключение конфигурации…");
        ResultReceiver result = new ResultReceiver(MAIN) {
            @Override protected void onReceiveResult(int resultCode, Bundle data) {
                if (resultCode == 1) {
                    app.getSharedPreferences("MainActivity", Context.MODE_PRIVATE)
                            .edit().putString("selected", id).apply();
                    finish(app, target);
                    if (previous != target) retire(app, previous);
                    return;
                }
                Session.desiredEngine = previous;
                if (previous == target) {
                    boolean restored = data != null && data.getBoolean("restored");
                    Session.switching = false;
                    if (restored) {
                        finish(app, previous);
                        Toast.makeText(app, "Не удалось переключить конфигурацию. Прежняя восстановлена.",
                                Toast.LENGTH_LONG).show();
                    } else {
                        Session.desiredEngine = Session.IDLE;
                        Session.report(Session.IDLE, "Не удалось восстановить соединение");
                    }
                    return;
                }
                ResultReceiver rollback = new ResultReceiver(MAIN) {
                    @Override protected void onReceiveResult(int code, Bundle ignored) {
                        if (code == 1) {
                            finish(app, previous);
                            Toast.makeText(app, "Не удалось переключить конфигурацию. Прежняя восстановлена.",
                                    Toast.LENGTH_LONG).show();
                        } else {
                            Session.switching = false;
                            Session.desiredEngine = Session.IDLE;
                            Session.report(Session.IDLE, "Не удалось восстановить соединение");
                        }
                    }
                };
                try {
                    launch(app, oldConfig, previous, false, rollback);
                } catch (Exception error) {
                    Session.switching = false;
                    Session.desiredEngine = Session.IDLE;
                    Session.report(Session.IDLE, "Не удалось восстановить соединение");
                }
            }
        };
        try {
            launch(app, config, target, previous == target, result);
        } catch (Exception error) {
            Session.switching = false;
            Session.desiredEngine = previous;
            Session.report(previous, "Не удалось переключить конфигурацию");
            Toast.makeText(app, "Не удалось переключить конфигурацию", Toast.LENGTH_LONG).show();
        }
    }

    private static void launch(Context context, String config, int engine, boolean sameEngine,
                               ResultReceiver receiver) {
        Intent intent = new Intent(context, engine == Session.XRAY ? XrayService.class : AwgService.class)
                .putExtra("config", config).putExtra("receiver", receiver);
        if (sameEngine) {
            intent.setAction(engine == Session.XRAY ? XrayService.SWITCH : AwgService.SWITCH);
            context.startService(intent);
        } else {
            intent.setAction(engine == Session.XRAY ? XrayService.START : AwgService.START);
            context.startForegroundService(intent);
        }
    }

    private static void retire(Context context, int engine) {
        context.stopService(new Intent(context, engine == Session.XRAY
                ? XrayService.class : AwgService.class));
    }

    private static void finish(Context context, int engine) {
        Session.switching = false;
        Session.desiredEngine = engine;
        if (engine == Session.AWG) {
            Session.report(Session.AWG, "Проверяем подключение…");
            context.sendBroadcast(new Intent(Session.ACTION_QUERY).setPackage(context.getPackageName()));
        } else {
            Session.report(Session.XRAY, Session.status);
        }
    }
}
