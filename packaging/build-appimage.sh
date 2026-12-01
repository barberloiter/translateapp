#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

version="$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)"
arch="$(uname -m)"
appdir="dist/translateapp-${version}-${arch}.AppDir"
output="dist/translateapp-${version}-${arch}.AppImage"

cargo build --release

rm -rf "$appdir"
mkdir -p "$appdir/usr/bin" "$appdir/usr/share/doc/translateapp" \
    "$appdir/usr/share/icons/hicolor/256x256/apps"

install -m 755 target/release/translateapp       "$appdir/usr/bin/translateapp"
install -m 755 target/release/translateapp-tui   "$appdir/usr/bin/translateapp-tui"
install -m 755 target/release/translateapp-popup "$appdir/usr/bin/translateapp-popup"
install -m 755 packaging/appimage/AppRun         "$appdir/AppRun"
install -m 644 data/translateapp.desktop         "$appdir/translateapp.desktop"
install -m 644 data/translateapp.svg             "$appdir/translateapp.svg"
install -m 644 data/translateapp.png             "$appdir/translateapp.png"
install -m 644 data/translateapp.png             "$appdir/usr/share/icons/hicolor/256x256/apps/translateapp.png"
install -m 644 LICENSE                           "$appdir/usr/share/doc/translateapp/LICENSE"

mkdir -p dist/.tools

runtime="${APPIMAGE_RUNTIME:-}"
if [ -z "$runtime" ]; then
    runtime="dist/.tools/runtime-x86_64"
    if [ ! -f "$runtime" ]; then
        url="https://github.com/AppImage/type2-runtime/releases/download/continuous/runtime-x86_64"
        echo "下载 AppImage runtime 到 $runtime"
        curl -L --fail --max-time 180 -o "$runtime" "$url" \
            || curl -L --fail --max-time 180 -o "$runtime" "https://ghproxy.net/$url"
    fi
fi

tool="${APPIMAGETOOL:-}"
if [ -z "$tool" ]; then
    if command -v appimagetool >/dev/null 2>&1; then
        tool="$(command -v appimagetool)"
    else
        cache="dist/.tools/appimagetool.AppImage"
        if [ ! -x "$cache" ]; then
            url="https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage"
            echo "下载 appimagetool 到 $cache"
            curl -L --fail --max-time 180 -o "$cache" "$url" \
                || curl -L --fail --max-time 180 -o "$cache" "https://ghproxy.net/$url"
            chmod +x "$cache"
        fi
        tool="$cache"
    fi
fi

ARCH="$arch" APPIMAGE_EXTRACT_AND_RUN=1 "$tool" --runtime-file "$runtime" "$appdir" "$output"
rm -rf "$appdir"

echo "已生成 $output"
