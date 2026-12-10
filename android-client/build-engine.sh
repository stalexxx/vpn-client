#!/bin/sh
set -eu
cd "$(dirname "$0")"
mkdir -p app/libs
cd engine
tools_dir="$(mktemp -d)"
trap 'rm -f "$tools_dir/gomobile" "$tools_dir/gobind"; rmdir "$tools_dir"' EXIT
GOBIN="$tools_dir" go install golang.org/x/mobile/cmd/gomobile golang.org/x/mobile/cmd/gobind
# anet accesses Go network internals on Android.
PATH="$tools_dir:$PATH" gomobile bind -target=android/arm64,android/amd64 -androidapi 26 -ldflags='-checklinkname=0 -s -w' -o ../app/libs/engine.aar .
