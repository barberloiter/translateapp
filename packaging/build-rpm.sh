#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

if ! command -v rpmbuild >/dev/null 2>&1; then
    echo "error: 未找到 rpmbuild；Debian 可安装 rpm 包，Fedora 可安装 rpm-build" >&2
    exit 1
fi

version="$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)"
tarball="dist/translateapp-${version}.tar.gz"

if [ ! -f "$tarball" ]; then
    ./packaging/build-source.sh
fi

topdir="$PWD/dist/rpmbuild"
rm -rf "$topdir"
mkdir -p "$topdir"

# --nodeps keeps this working on non-Fedora build hosts. The spec still
# lists BuildRequires/Requires for users building on Fedora/RHEL.
rpmbuild -bb --nodeps \
    --define "_topdir $topdir" \
    --define "_sourcedir $PWD/dist" \
    --define "_buildhost builder" \
    packaging/rpm/translateapp.spec

find "$topdir/RPMS" -name '*.rpm' -exec cp -v {} dist/ \;
rm -rf "$topdir"

echo "已生成 dist/translateapp-${version}-*.rpm"
