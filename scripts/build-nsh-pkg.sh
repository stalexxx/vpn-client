#!/bin/bash
# Build a root-owned macOS installer for the experimental Native Shell client.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${1:-$ROOT/dist}"
XRAY_BIN="${XRAY_BIN:-$ROOT/dist/xray-26.11.9/xray}"
GEO_DIR="${GEO_DIR:-$(dirname "$XRAY_BIN")}" 
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
[ -n "$VERSION" ] && [ -x "$XRAY_BIN" ] || { echo "Set XRAY_BIN to an executable Xray binary" >&2; exit 1; }
case "$(uname -m)" in
  arm64) AWG="$ROOT/assets/awgsocks-darwin-arm64" ;;
  x86_64) AWG="$ROOT/assets/awgsocks-darwin-amd64" ;;
  *) echo "Unsupported architecture" >&2; exit 1 ;;
esac
[ -x "$AWG" ] || { echo "Missing awgsocks: $AWG" >&2; exit 1; }
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
mkdir -p "$OUT" "$STAGE/root/Applications"
cargo build --release --manifest-path "$ROOT/Cargo.toml" --bin vpn-tun-helper --bin vpn-core
nsh package --target macos "$ROOT/native-shell-client" --out "$STAGE/nsh-client" --id local.vpn-client.nativeshell --app-version "$VERSION"
nsh package --target macos "$ROOT/native-shell-admin" --out "$STAGE/nsh-admin" --id local.vpn-admin.nativeshell --app-version "$VERSION"
ADMIN_APP="$STAGE/root/Applications/VPNAdmin.app"
ditto "$STAGE/nsh-admin/VPN Admin.app" "$ADMIN_APP"
codesign --force --deep --sign - "$ADMIN_APP"
codesign --verify --deep --strict "$ADMIN_APP"
APP="$STAGE/root/Applications/VPNClientNSH.app"
ditto "$STAGE/nsh-client/VPNClient.app" "$APP"
mkdir -p "$APP/Contents/Helpers" "$APP/Contents/Resources"
cp "$ROOT/target/release/vpn-tun-helper" "$APP/Contents/Helpers/vpn-tun-helper"
cp "$ROOT/target/release/vpn-core" "$APP/Contents/Helpers/vpn-mcp"
cp "$XRAY_BIN" "$APP/Contents/Helpers/xray"
cp "$AWG" "$APP/Contents/Helpers/awgsocks"
cp "$ROOT/assets/AppIcon.icns" "$APP/Contents/Resources/AppIcon.icns"
for db in geoip.dat geosite.dat; do
  if [ -f "$GEO_DIR/$db" ]; then cp "$GEO_DIR/$db" "$APP/Contents/Resources/$db"; fi
done
chmod 755 "$APP/Contents/Helpers/"*
/usr/libexec/PlistBuddy -c 'Add :CFBundleIconFile string AppIcon' "$APP/Contents/Info.plist" 2>/dev/null || /usr/libexec/PlistBuddy -c 'Set :CFBundleIconFile AppIcon' "$APP/Contents/Info.plist"
codesign --force --deep --sign - "$APP"
codesign --verify --deep --strict "$APP"
pkgbuild --root "$STAGE/root" --ownership recommended --identifier local.vpn-client.nativeshell.pkg --version "$VERSION" "$OUT/VPNClientNSH-$VERSION.pkg"
echo "Built $OUT/VPNClientNSH-$VERSION.pkg"
