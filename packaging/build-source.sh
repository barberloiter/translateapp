#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

version="$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)"
prefix="translateapp-${version}"
tarball="dist/${prefix}.tar.gz"

mkdir -p dist

if ! git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    echo "error: 源码 tarball 需要 git 仓库（git archive）" >&2
    exit 1
fi

if ! git diff --quiet || ! git diff --cached --quiet; then
    echo "warning: 工作区有未提交的改动；tarball 将使用 HEAD 的内容" >&2
fi

git archive --format=tar.gz --prefix="${prefix}/" -o "$tarball" HEAD
echo "已生成 $tarball"
