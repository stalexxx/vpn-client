#!/bin/bash
# Build vpn-client/android/libs/glue.aar from the Java VPN services glue (VpnService, AWG service,
# QS tile, the geoip.dat asset) and fetch the AmneziaWG, ZXing and ZXing-core artifacts. The NSH app lists glue.aar and them in nsh.json
# "android.libraries"; the Go Xray engine AAR is built by android-client/build-engine.sh.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
GLUE="$ROOT/vpn-client/android"
SDK="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
PLATFORM_JAR="$SDK/platforms/android-35/android.jar"
BUILD_TOOLS="$(ls -d "$SDK"/build-tools/*/ | sort -V | tail -1)"
AAPT2="$BUILD_TOOLS/aapt2"
AMNEZIA_AAR="$GLUE/libs/amneziawg-android-2.3.7.aar"
ENGINE_AAR="$ROOT/android-client/app/libs/engine.aar"
[ -f "$ENGINE_AAR" ] || { echo "Missing Xray engine AAR: $ENGINE_AAR (run android-client/build-engine.sh)" >&2; exit 1; }
mkdir -p "$GLUE/libs"
# Maven artifacts listed in nsh.json "android.libraries", pinned by SHA-256.
fetch() { # <repository> <path> <sha256> [file name]
  local file="$GLUE/libs/${4:-${2##*/}}"
  [ -f "$file" ] && [ "$(shasum -a 256 "$file" | cut -d' ' -f1)" = "$3" ] && return
  curl -fsSL -o "$file.part" "$1/$2"
  [ "$(shasum -a 256 "$file.part" | cut -d' ' -f1)" = "$3" ] || { rm -f "$file.part"; echo "Checksum mismatch: $2" >&2; exit 1; }
  mv "$file.part" "$file"
}
CENTRAL=https://repo1.maven.org/maven2
GOOGLE=https://dl.google.com/dl/android/maven2
fetch "$CENTRAL" com/zaneschepke/amneziawg-android/2.3.7/amneziawg-android-2.3.7.aar b08c96190d34244626cad1db79618f1658481974a829a2c42527d7a6989c3429
# The embedded AAR does not bundle the ZXing core classes; they ship as a plain jar.
fetch "$CENTRAL" com/journeyapps/zxing-android-embedded/4.3.0/zxing-android-embedded-4.3.0.aar 4ab03353127c34e55cbb80fbc9a34031decbcfb1ec5e8f991944d2d494621a33
fetch "$CENTRAL" com/google/zxing/core/3.4.1/core-3.4.1.jar acfa30338c26267b6cab665509c2251bb96e8350bfcad89d59b949ba77011f8d zxing-core-3.4.1.jar
# nsh does not resolve Maven dependencies: what AmneziaWG needs at run time is listed by hand.
fetch "$CENTRAL" com/getkeepsafe/relinker/relinker/1.4.5/relinker-1.4.5.aar b03b4d113a9fef79400ae854c17757c2915725e6ffd1d61116eadaeb5613374a
fetch "$CENTRAL" com/squareup/okhttp3/okhttp-android/5.3.0/okhttp-android-5.3.0.aar 77f6237a2919c1c58ff8e05ba0275cb7104f0158701809d27ddc6a875753d7f7
fetch "$CENTRAL" com/squareup/okhttp3/okhttp-dnsoverhttps/5.3.0/okhttp-dnsoverhttps-5.3.0.jar 2631aa4181822a9449ba08f4f270b941826a7ea1b8d260e9565dd03a54ebd071
fetch "$CENTRAL" com/squareup/okio/okio-jvm/3.16.2/okio-jvm-3.16.2.jar a0a9f1abfb90c0a37b9c847cea39fff26d15f39253f5175632cdb948c96318d0
fetch "$CENTRAL" org/jetbrains/kotlin/kotlin-stdlib/2.2.21/kotlin-stdlib-2.2.21.jar 6558a3d233da56a20934b32159f9db5f86ed5816ef098f78a2c223dc6abb79dd
fetch "$GOOGLE" androidx/startup/startup-runtime/1.2.0/startup-runtime-1.2.0.aar f51d361d17b30b09cfb9e2aebf301d113f99437cbf462a066092795fb60eddd2
fetch "$GOOGLE" androidx/tracing/tracing/1.0.0/tracing-1.0.0.aar 07b8b6139665b884a162eccf97891ca50f7f56831233bf25168ae04f7b568612
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/gen" "$WORK/classes" "$WORK/engine" "$WORK/amnezia"
printf '<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="io.vpn.client"/>\n' > "$WORK/AndroidManifest.xml"
"$AAPT2" compile --dir "$GLUE/res" -o "$WORK/res.zip"
# Resources are linked by nsh from android/res for packaged builds (the app's own win there);
# they also ship inside the AAR because the `nsh run` development host links only AAR resources
# and rejects R references no listed library defines. Classes are compiled against non-final
# ids so that they read the ids nsh assigns in the APK.
"$AAPT2" link --non-final-ids --output-text-symbols "$WORK/R.txt" -o "$WORK/out.apk" -I "$PLATFORM_JAR" --manifest "$WORK/AndroidManifest.xml" --java "$WORK/gen" "$WORK/res.zip"
(cd "$WORK/engine" && unzip -qo "$ENGINE_AAR" classes.jar)
(cd "$WORK/amnezia" && unzip -qo "$AMNEZIA_AAR" classes.jar)
find "$GLUE/glue/src" -name '*.java' > "$WORK/sources.txt"
find "$WORK/gen" -name 'R.java' >> "$WORK/sources.txt"
javac --release 17 -classpath "$PLATFORM_JAR:$WORK/engine/classes.jar:$WORK/amnezia/classes.jar" \
  -d "$WORK/classes" @"$WORK/sources.txt"
# nsh generates io.vpn.client.R from R.txt; a second copy here would carry the wrong ids.
rm "$WORK/classes/io/vpn/client/R.class" "$WORK/classes/io/vpn/client/R\$"*.class
mkdir -p "$WORK/aar/assets" "$GLUE/libs"
jar cf "$WORK/aar/classes.jar" -C "$WORK/classes" .
cp "$WORK/AndroidManifest.xml" "$WORK/R.txt" "$WORK/aar/"
cp -R "$GLUE/res" "$WORK/aar/res"
cp "$ROOT/android-client/app/src/main/assets/geoip.dat" "$WORK/aar/assets/"
rm -f "$GLUE/libs/glue.aar" "$GLUE/libs/glue.jar"
(cd "$WORK/aar" && zip -qr "$GLUE/libs/glue.aar" .)
echo "Built $GLUE/libs/glue.aar"
