#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

version="$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)"
arch="$(dpkg --print-architecture)"
# 打包暂存目录放在系统临时目录：仓库所在文件系统可能不支持 Unix 权限
# （如 NTFS/exFAT 挂载为 777），而 dpkg-deb 要求 DEBIAN 目录权限在 0755-0775 之间。
staging="$(mktemp -d)"
trap 'rm -rf "$staging"' EXIT
root="$staging/translateapp_${version}_${arch}"
deb="dist/translateapp_${version}_${arch}.deb"

cargo build --release

rm -rf "$root"
mkdir -p \
    "$root/DEBIAN" \
    "$root/usr/bin" \
    "$root/usr/share/applications" \
    "$root/usr/share/icons/hicolor/scalable/apps" \
    "$root/usr/share/doc/translateapp" \
    "$root/etc/xdg/autostart"

install -m 755 target/release/translateapp "$root/usr/bin/translateapp"
install -m 755 target/release/translateapp-tui "$root/usr/bin/translateapp-tui"
install -m 755 target/release/translateapp-popup "$root/usr/bin/translateapp-popup"
install -m 644 data/translateapp.desktop "$root/usr/share/applications/translateapp.desktop"
install -m 644 data/translateapp-autostart.desktop "$root/etc/xdg/autostart/translateapp.desktop"
install -m 644 data/translateapp.svg "$root/usr/share/icons/hicolor/scalable/apps/translateapp.svg"
install -m 644 LICENSE "$root/usr/share/doc/translateapp/LICENSE"
install -m 644 README.md "$root/usr/share/doc/translateapp/README.md"
install -m 644 packaging/prerm "$root/DEBIAN/prerm"
chmod 755 "$root/DEBIAN/prerm"

cat > "$root/usr/share/doc/translateapp/copyright" <<'EOF'
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: translateapp
License: MIT
 This project is licensed under the MIT License.
 The complete license text is installed at
 /usr/share/doc/translateapp/LICENSE.
EOF

installed_size="$(du -sk "$root" | cut -f1)"

cat > "$root/DEBIAN/control" <<EOF
Package: translateapp
Version: ${version}
Section: utils
Priority: optional
Architecture: ${arch}
Installed-Size: ${installed_size}
Maintainer: translateapp contributors <barberloiter@users.noreply.github.com>
Homepage: https://github.com/barberloiter/translateapp
Depends: libc6 (>= 2.39), libgcc-s1, wl-clipboard, tesseract-ocr, curl (>= 7.87), wtype
Recommends: spectacle, xdg-desktop-portal, xdg-desktop-portal-kde, speech-dispatcher, espeak-ng, tesseract-ocr-chi-sim, tesseract-ocr-eng, konsole | x-terminal-emulator
Description: Lightweight selection, input and screenshot translator
 A small Linux translation assistant with a terminal UI, a selection
 popup and screenshot OCR. The resident backend only handles hotkeys,
 selection watching, configuration, OCR and TTS; the GUI popup is
 started on demand as a separate process.
EOF

mkdir -p dist
dpkg-deb --build --root-owner-group "$root" "$deb"
rm -rf "$root"
echo "已生成 $deb"
