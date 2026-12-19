#!/bin/bash
# Build the Windows x64 Native Shell client on Windows or with cargo-xwin on macOS/Linux.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${1:-$ROOT/dist}"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
CACHE="$ROOT/dist/.win"
XRAY_ZIP="${XRAY_ZIP:-$CACHE/xray.zip}"
WINTUN_ZIP="${WINTUN_ZIP:-$CACHE/wintun.zip}"
mkdir -p "$CACHE" "$OUT"
[ -f "$XRAY_ZIP" ] || curl -fsSL -o "$XRAY_ZIP" https://github.com/XTLS/Xray-core/releases/latest/download/Xray-windows-64.zip
[ -f "$WINTUN_ZIP" ] || curl -fsSL -o "$WINTUN_ZIP" https://www.wintun.net/builds/wintun-0.14.1.zip
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
if [ -n "${NSH_WINDOWS_PREBUILT:-}" ]; then
  mkdir -p "$STAGE/package"
  cp -R "$NSH_WINDOWS_PREBUILT" "$STAGE/package/VPNClient"
else
  nsh package --target windows "$ROOT/vpn-client" --out "$STAGE/package" --id local.vpn-client.nativeshell --app-version "$VERSION" --icon "$ROOT/assets/icon-1024.png"
fi
APP="$STAGE/package/VPNClient"
[ -f "$APP/VPNClient.exe" ] || { echo "Missing Native Shell Windows executable" >&2; exit 1; }
mkdir -p "$STAGE/xray" "$STAGE/wintun" "$APP/bin" "$APP/resources" "$APP/nsh"
# The window/notifications and taskbar icon: nsh package writes it from --icon; keep a copy if the packager omitted it.
[ -f "$APP/nsh/icon.ico" ] || cp "$ROOT/assets/icon.ico" "$APP/nsh/icon.ico"
unzip -q "$XRAY_ZIP" -d "$STAGE/xray"
unzip -q "$WINTUN_ZIP" -d "$STAGE/wintun"
cp "$STAGE/xray/xray.exe" "$APP/bin/vpnclient-xray.exe"
cp "$STAGE/wintun/wintun/bin/amd64/wintun.dll" "$APP/bin/wintun.dll"
cp "$STAGE/xray/geoip.dat" "$STAGE/xray/geosite.dat" "$APP/resources/"
cp "$STAGE/xray/LICENSE" "$APP/bin/LICENSE-Xray.txt"
cp "$STAGE/wintun/wintun/LICENSE.txt" "$APP/bin/LICENSE-Wintun.txt"
cat > "$APP/README.txt" <<'TXT'
VPN Client для Windows x64

Распакуйте архив целиком и запустите Launch.exe.
Windows запросит права администратора для создания TUN-адаптера.
Приложение использует Xray и Wintun из папки bin; не переносите exe отдельно.
Для Windows доступны импортированные конфигурации и подписки.
TXT
makensis -V2 -DOUT="$APP/Launch.exe" -DICON="$ROOT/assets/icon.ico" "$ROOT/scripts/nsh-launcher.nsi"
SETUP="$OUT/VPNClient-Setup-$VERSION.msi"
wixl -a x64 -D "Version=$VERSION" -D "Stage=$APP" -o "$SETUP" "$ROOT/scripts/nsh-installer.wxs"
echo "Built $SETUP"
ARCHIVE="$OUT/VPNClient-Windows-$VERSION.zip"
(cd "$STAGE/package" && zip -qr "$STAGE/windows.zip" VPNClient)
cp "$STAGE/windows.zip" "$ARCHIVE"
echo "Built $ARCHIVE"
