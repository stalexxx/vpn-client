# Релизы

Единый документ на все артефакты: десктоп (macOS/Windows/Linux), Android APK и публикация в GitHub Releases. CI (`.github/workflows/rust.yml`) только тесты и clippy — релизы собираются и публикуются локально.

Репозиторий: `https://github.com/stalexxx/vpn-client`.

## Версии

- Десктоп: три `Cargo.toml` (`vpn-core`, `src-tauri`, `gpui-client`) + два `tauri.conf.json` + три lockfile руками. `admin-topcoat` остаётся `0.1.0`. Подробная процедура сверки версий — раздел «Версии» ниже.
- Android: независимая версия `0.1.x` (`versionCode` строго растёт, `versionName` — `-PvName`).
- Теги: десктоп — `v<версия>` (совпадает с версией пакетов), Android — `android-<версия>`.

Перед релизом закоммитить и запушить изменения, из которых собран артефакт: релиз должен собираться из запушенного коммита, а не из грязного дерева.

## Android APK

Нужны JDK 17+, Go 1.27.4, Android SDK Platform 36, NDK 27. `app/libs/engine.aar` в git не хранится, собирается из `engine/`:

```sh
cd android-client
export ANDROID_HOME="$HOME/Library/Android/sdk"
[ -f app/libs/engine.aar ] || ./build-engine.sh
```

Подпись настраивается файлом `android-client/keystore.properties` (в git не входит) и ключом `android-client/release.jks`:

```properties
storeFile=release.jks
storePassword=…
keyAlias=vpnclient
keyPassword=…
```

Сертификат: RSA 4096, SHA-256 `18:C7:DB:3C:4D:65:83:28:B0:08:9B:BD:1B:40:8A:35:28:DC:94:33:4D:75:C5:8A:A8:DA:D9:E0:E4:0A:B2:77`. **Бэкап ключа и пароля обязателен**: с другим ключом обновления поверх установленного приложения невозможны. Если `keystore.properties` нет, `assembleRelease` соберёт неподписанный APK.

Сборка:

```sh
./gradlew :app:assembleRelease -PvName=0.1.1 -PvCode=2
cp app/build/outputs/apk/release/app-release.apk /tmp/VPNClient-0.1.1.apk
"$ANDROID_HOME/build-tools/36.0.0/apksigner" verify --print-certs /tmp/VPNClient-0.1.1.apk
```

APK универсальный: `arm64-v8a` + `x86_64`, ~91 МБ, `minSdk 26`, `targetSdk 35`.

Публикация (релиз помечается Latest — по нему ориентируются Obtainium и другие клиенты обновлений):

```sh
gh release create android-0.1.1 /tmp/VPNClient-0.1.1.apk \
  --title "Android 0.1.1" --notes "…"
```

Проверка: `gh release view android-0.1.1 --json tagName,isLatest,assets`. На телефоне в Obtainium (добавлено по URL репозитория) должны появиться версия, тег «Последняя», ассет `VPNClient-<версия>.apk` и совпадающий хеш сертификата.

Установка на устройство: `adb install -r /tmp/VPNClient-0.1.1.apk`. Поверх debug-сборки релиз не встанет — нужен `adb uninstall io.vpn.client` (данные приложения, включая профили и подписки, пропадут).

## macOS

```sh
DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer scripts/build-gpui-pkg.sh  # dist/VPNClient-GPUI-<версия>.pkg
scripts/build-pkg.sh [каталог]                                                      # dist/VPNClient-<версия>.pkg
```

- `build-gpui-pkg.sh` требует полный Xcode (иначе `xcrun: unable to find utility "metal"`), версия берётся из `gpui-client/Cargo.toml`.
- `build-pkg.sh` (исходный Tauri-клиент) читает версию из `src-tauri/Cargo.toml`; поддерживает `TARGET=`, `UNIVERSAL=1 XRAY_X86_64=`, `XRAY_BIN=`, `GEO_DIR=`.
- Установка: `sudo installer -pkg dist/… -target /`. Запускать приложение только из `/Applications`: helper доверяет root-owned бандлу и не работает из `target/`.
- `scripts/build-nsh-pkg.sh` собирает экспериментальный Native Shell клиент и в обычный релиз не входит.

## Windows и Linux

```sh
scripts/build-nsh-win.sh    # MSI и ZIP Native Shell; нужны wixl и makensis
scripts/build-win.sh        # dist/VPNClient-Windows-<версия>.zip + dist/VPNClient-Setup-<версия>.exe
scripts/build-linux-deb.sh  # на Linux-машине: dist/vpn-client_<версия>_amd64.deb
```

Для кросс-сборки Windows с macOS нужны `rustup target add x86_64-pc-windows-gnu` и `brew install mingw-w64`; Xray и wintun кешируются в `dist/.win`.

## GitHub Release

```sh
gh release create v0.4.1 \
  dist/VPNClient-GPUI-0.4.1.pkg dist/VPNClient-0.4.1.pkg dist/VPNClient-Windows-0.4.1.zip \
  --title "VPN Client 0.4.1" --notes "…"
```

Тег `v<версия>` должен совпадать с версией внутри пакетов: скрипты читают её из `Cargo.toml`, а не из тега.

## Версии: сверка десктопа

Источники, которые обязаны совпадать: `Cargo.toml:3` (`vpn-core`), `src-tauri/Cargo.toml:3`, `gpui-client/Cargo.toml:3`, `src-tauri/tauri.conf.json:4` и `src-tauri/tauri.admin.conf.json:4` (равны версии `src-tauri`). Lockfile правятся руками: `Cargo.lock` (3 вхождения), `src-tauri/Cargo.lock` (2), `gpui-client/Cargo.lock` (2); не трогать неотслеживаемый `admin-topcoat/Cargo.lock`.

Проверки из корня:

```sh
git grep -n '0\.4\.0'                                                     # старое значение — пусто
jq -r .version src-tauri/tauri.conf.json src-tauri/tauri.admin.conf.json
cargo metadata --no-deps --offline --format-version 1 \
  | jq -r '.packages[] | "\(.name) \(.version)"' | grep -E '^(vpn-|admin-topcoat)'
cargo metadata --locked --offline --format-version 1 > /dev/null && echo lock-ok
cargo check --locked --offline -q --bin vpn-core
```

## Грабли

- `versionCode` обязан расти, иначе Android и Obtainium не предложат обновление; имя ассета — `VPNClient-<версия>.apk`.
- Debug- и release-подписи несовместимы: установка release поверх debug = удаление приложения с потерей данных.
- `targetSdk 35`: для публикации в Google Play с августа 2026 требуется 36.
- F-Droid закрыт: нет файла `LICENSE` и `engine.aar` — пребилт `.so` (~70 МБ), а их buildserver собирает только из исходников.
- Кеши `dist/` не удалять: `dist/.win`, `dist/.geo`, `dist/xray-*` нужны для сборок.
- Latest-релиз должен содержать профильный ассет: Obtainium берёт APK только из latest.
