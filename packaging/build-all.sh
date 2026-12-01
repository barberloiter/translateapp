#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

./packaging/build-deb.sh
./packaging/build-source.sh
./packaging/build-rpm.sh
./packaging/build-appimage.sh

install -m 644 packaging/arch/PKGBUILD dist/PKGBUILD

(
    cd dist
    sha256sum translateapp_*.deb translateapp-*.rpm translateapp-*.AppImage \
        translateapp-*.tar.gz PKGBUILD > SHA256SUMS
)

echo
echo "dist/ 中的发布文件："
ls -lh dist/*.deb dist/*.rpm dist/*.AppImage dist/*.tar.gz dist/PKGBUILD dist/SHA256SUMS
