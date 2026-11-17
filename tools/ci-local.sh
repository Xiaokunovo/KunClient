#!/usr/bin/env bash
# KunClient 本地 CI 闸门 —— 与 .github/workflows/ci.yml 同一套命令。
# 用法（Windows + MSYS2）：
#   E:\msys64\usr\bin\bash.exe tools/ci-local.sh [--artifacts] [--quick]
# --quick 只跑构建与全量测试（日常开发）；默认全套（构建 + 测试 + 一致性闸门）。
set -euo pipefail

# PATH 必须最先修：MSYS2 的最小 PATH 里没有 dirname/sed/head。
export PATH="/usr/bin:/bin:/mingw64/bin:$PATH"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SRC="$ROOT/src/cpp"

QUICK=0
ARTIFACTS=0
for arg in "$@"; do
  case "$arg" in
    --quick) QUICK=1 ;;
    --artifacts) ARTIFACTS=1 ;;
    *) echo "unknown arg: $arg" >&2; exit 2 ;;
  esac
done

VER="$(sed -n 's/.*kVersionString[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' "$SRC/kc/version.h" | head -n1)"
echo "==> version.h: $VER"

echo "==> [1/3] cmake configure + build"
(cd "$SRC" && cmake --preset mingw64-release >/dev/null)
(cd "$SRC" && cmake --build --preset release)

echo "==> [2/3] ctest (full suite)"
(cd "$SRC" && ctest --test-dir build --output-on-failure)

if [ "$QUICK" = "1" ]; then
  echo "==> --quick：跳过一致性闸门"
  exit 0
fi

echo "==> [3/3] consistency gates"
(cd "$ROOT" && node tools/release-check.js)
(cd "$ROOT" && node tools/release-popup.js "$VER")

if [ "$ARTIFACTS" = "1" ]; then
  echo "==> artifacts gate (release only)"
  (cd "$ROOT" && node tools/release-check.js --artifacts)
fi

echo "OK — ci-local ${VER} passed"
