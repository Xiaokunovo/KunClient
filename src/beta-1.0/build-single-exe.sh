#!/usr/bin/env bash
# ─────────────────────────────────────────────────────────────────────────────
#  KunClient Rust — **单文件 exe**
#
#  产物：一个 exe，自带 platform-tools / scrcpy，运行时自动展开到缓存目录。
#
#  怎么做到的：
#    1. cargo build 出 KunClient.exe（busybox：开界面 / 当 CLI 都用它）；
#    2. 把 platform-tools/ + scrcpy/ 压成 ZIP；
#    3. 把 ZIP **追加**到 exe 末尾，再写 24 字节尾部索引（见 embedded_bundle.rs）；
#    4. 程序启动时读索引、解 ZIP 到 %LOCALAPPDATA%\KunClientState\cache\，
#       并用 `.bundle-version` 标记避免每次启动都重解。
#
#  ⚠️ 构建顺序有硬约束：**先 UPX 压 exe，后追加 ZIP**。
#     反过来会让 UPX 看到「末尾有异常数据」而拒绝处理，或把 ZIP 一起压坏。
#
#  用法：
#    ./build-single-exe.sh              # 全量
#    ./build-single-exe.sh --no-upx     # 不压缩主程序（排查崩溃用）
#    ./build-single-exe.sh --no-build   # 跳过 cargo build
# ─────────────────────────────────────────────────────────────────────────────
set -uo pipefail

SRC_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SRC_DIR/../.." && pwd)"

MSYS_ROOT="${MSYS_ROOT:-/e/msys64}"
MINGW_BIN="$MSYS_ROOT/mingw64/bin"
WIN_HOME=""
if [ -n "${USERPROFILE:-}" ]; then
    WIN_HOME="/$(echo "$USERPROFILE" | sed -E 's#^([A-Za-z]):#\L\1#; s#\\#/#g')"
fi
export PATH="$MINGW_BIN:${WIN_HOME:+$WIN_HOME/.cargo/bin}:$HOME/.cargo/bin:/usr/bin:/bin:/c/Windows/System32:/c/Windows"
export MSYSTEM=MINGW64

CARGO_BIN="${CARGO_BIN:-}"
if [ -z "$CARGO_BIN" ]; then
    if command -v cargo.exe >/dev/null 2>&1; then CARGO_BIN="$(command -v cargo.exe)"
    elif [ -n "$WIN_HOME" ] && [ -x "$WIN_HOME/.cargo/bin/cargo.exe" ]; then CARGO_BIN="$WIN_HOME/.cargo/bin/cargo.exe"; fi
fi
UPX_BIN="${UPX_BIN:-$MINGW_BIN/upx.exe}"
[ -x "$UPX_BIN" ] || { [ -x "$MSYS_ROOT/ucrt64/bin/upx.exe" ] && UPX_BIN="$MSYS_ROOT/ucrt64/bin/upx.exe"; }

UPX=1
DO_BUILD=1
for arg in "$@"; do
    case "$arg" in
        --no-upx)   UPX=0 ;;
        --no-build) DO_BUILD=0 ;;
        -h|--help)  sed -n '2,30p' "${BASH_SOURCE[0]}"; exit 0 ;;
        *) echo "未知参数：$arg" >&2; exit 2 ;;
    esac
done

log()  { printf '\033[36m[%s]\033[0m %s\n' "$(date +%H:%M:%S)" "$*"; }
warn() { printf '\033[33m[警告]\033[0m %s\n' "$*"; }
fail() { printf '\033[31m[错误]\033[0m %s\n' "$*" >&2; exit 1; }

[ -x "$CARGO_BIN" ] || fail "找不到 cargo"

VERSION="$(grep -m1 -E '^version[[:space:]]*=' "$SRC_DIR/Cargo.toml" | sed -E 's/.*"(.*)".*/\1/')"
CHANNEL="${KUN_CHANNEL:-free}"
[[ "$VERSION" =~ ^[A-Za-z0-9][A-Za-z0-9.+-]*$ ]] || fail "无效版本号：$VERSION"
[[ "$CHANNEL" =~ ^[A-Za-z0-9][A-Za-z0-9_-]*$ ]] || fail "无效渠道：$CHANNEL"
DATE="$(date +%Y%m%d)"
OUT_DIR="$SRC_DIR/dist-single"
EXE_OUT="$OUT_DIR/KunClient-${VERSION}-${CHANNEL}-${DATE}.exe"
mkdir -p "$OUT_DIR"

log "版本 $VERSION · 渠道 $CHANNEL · 单文件 exe"

# ── [1] 构建 ─────────────────────────────────────────────────────────────────
if [ "$DO_BUILD" = "1" ]; then
    log "[1/6] cargo build --release"
    ( cd "$SRC_DIR" && "$CARGO_BIN" build --release -p kun-ui ) || fail "cargo build 失败"
else
    log "[1/6] 跳过构建"
fi
SRC_EXE="$SRC_DIR/target/release/kun-ui.exe"
[ -f "$SRC_EXE" ] || fail "缺构建产物：$SRC_EXE"

# ── [2] 收集随包工具 ─────────────────────────────────────────────────────────
# 从最近一次 build-release.sh 的产物里取（那是解压好的 platform-tools / scrcpy）。
log "[2/6] 收集随包工具"
PREV="$(ls -d "$SRC_DIR"/dist/KunClient-Rust-*-${CHANNEL}-* 2>/dev/null \
    | while read -r d; do [ -d "$d/bin/assets" ] && echo "$d"; done | sort | tail -1)"
[ -n "$PREV" ] || fail "找不到分层包产物，先跑一次 ./build-release.sh"

STAGE="$(mktemp -d "$OUT_DIR/.stage.XXXXXXXX")" || fail "无法创建暂存目录"
trap 'rm -rf "$STAGE"' EXIT

for pair in "tools:platform-tools" "scrcpy:scrcpy"; do
    z="${pair%%:*}"; target="${pair##*:}"
    zf="$PREV/bin/assets/$z.zip"
    [ -f "$zf" ] || { warn "缺 $z.zip，跳过 $target"; continue; }
    mkdir -p "$STAGE/$target"
    ( cd "$STAGE/$target" && unzip -oq "$zf" ) || fail "解压 $z.zip 失败"
    # zip 内若带版本目录则摊平（scrcpy-win64-v4.1/）
    if [ ! -f "$STAGE/$target/adb.exe" ] && [ ! -f "$STAGE/$target/scrcpy.exe" ]; then
        inner="$(find "$STAGE/$target" -mindepth 1 -maxdepth 1 -type d | head -1)"
        [ -n "$inner" ] && { mv "$inner"/* "$STAGE/$target/" 2>/dev/null; rmdir "$inner" 2>/dev/null; }
    fi
    log "  $target：$(find "$STAGE/$target" -type f | wc -l) 个文件"
done
[ -f "$STAGE/platform-tools/adb.exe" ] || fail "随包必须有 platform-tools/adb.exe"
[ -f "$STAGE/scrcpy/scrcpy.exe" ] || fail "随包必须有 scrcpy/scrcpy.exe"

# ── [3] 主程序 strip + UPX ───────────────────────────────────────────────────
log "[3/6] 主程序 strip + UPX"
cp -f "$SRC_EXE" "$EXE_OUT"
"$MINGW_BIN/strip.exe" "$EXE_OUT" 2>/dev/null || true
if [ "$UPX" = "1" ] && [ -x "$UPX_BIN" ]; then
    before=$(stat -c%s "$EXE_OUT")
    # 🔴 必须在追加 ZIP **之前**压缩：UPX 会重写 PE 节区，
    #    压完再追加的数据段它看不到，也不会破坏。
    "$UPX_BIN" --best --lzma --quiet "$EXE_OUT" || fail "UPX 压缩失败"
    log "  程序本体：$before → $(stat -c%s "$EXE_OUT") 字节"
else
    log "  跳过 UPX"
fi

# ── [4] 打资源 ZIP 并追加 ────────────────────────────────────────────────────
log "[4/6] 打包随包资源并追加到 exe"
ASSET_ZIP="$STAGE/bundle.zip"
PYTHON_BIN=""
for cand in "$MSYS_ROOT/mingw64/bin/python.exe" "$MSYS_ROOT/usr/bin/python3.exe" python python3; do
    command -v "$cand" >/dev/null 2>&1 && { PYTHON_BIN="$cand"; break; }
done
[ -n "$PYTHON_BIN" ] || fail "需要 python 来打包资源（或手动提供 zip 命令）"

# 用 Python 写 ZIP：zip 命令本机没装；Compress-Archive 在中文路径下静默失败。
"$PYTHON_BIN" - "$STAGE" "$ASSET_ZIP" <<'PY' || fail "资源 ZIP 打包失败"
import os, sys, zipfile
stage, dst = sys.argv[1], sys.argv[2]
with zipfile.ZipFile(dst, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
    for sub in ("platform-tools", "scrcpy"):
        root_dir = os.path.join(stage, sub)
        for root, _dirs, files in os.walk(root_dir):
            for f in files:
                full = os.path.join(root, f)
                # 归档内路径用正斜杠，且相对 stage 根 —— 解压时落到 cache/platform-tools/…
                z.write(full, os.path.relpath(full, stage).replace(os.sep, "/"))
PY
log "  资源包：$(stat -c%s "$ASSET_ZIP") 字节"

# 追加 ZIP + 24 字节索引（与 embedded_bundle.rs 的 INDEX_LEN / MAGIC 对齐）
OFFSET=$(stat -c%s "$EXE_OUT")
SIZE=$(stat -c%s "$ASSET_ZIP")
cat "$ASSET_ZIP" >> "$EXE_OUT"
# 小端 u64 offset + u64 size + 8 字节魔数
"$PYTHON_BIN" - "$EXE_OUT" "$OFFSET" "$SIZE" <<'PY' || fail "写尾部索引失败"
import struct, sys
path, off, size = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
with open(path, "ab") as f:
    f.write(struct.pack("<QQ", off, size) + b"KCEMBED1")
PY
log "  尾部索引已写入（offset=$OFFSET size=$SIZE）"

# ── [5] 脱环境实测：真的能从单 exe 展开 ─────────────────────────────────────
log "[5/6] 脱环境实测（隔离状态目录，验证首次展开）"
CLN_PATH=$(echo "$PATH" | tr ':' '\n' \
    | grep -v 'msys64/mingw64/bin' | grep -v '\.cargo/bin' | grep -v '^/mingw64/bin$' | paste -sd: -)
case ":$CLN_PATH:" in *':/c/Windows/System32:'*) ;; *) CLN_PATH="/c/Windows/System32:/c/Windows:$CLN_PATH" ;; esac

SMOKE="$(mktemp -d "$OUT_DIR/.smoke.XXXXXXXX")" || fail "无法创建冒烟目录"
trap 'rm -rf "$STAGE" "$SMOKE"' EXIT

# ① CLI 模式可用（busybox）
CLI_OUT=$( env PATH="$CLN_PATH" KUN_STATE_ROOT="$SMOKE" "$EXE_OUT" --version 2>&1 )
echo "$CLI_OUT" | grep -q '"version"' || fail "单 exe 的 CLI 模式不可用：$CLI_OUT"
log "  CLI/busybox 模式 ✓"

# ② 启动界面 → 触发内嵌资源展开
(
    cd "$OUT_DIR" || exit 1
    env PATH="$CLN_PATH" KUN_STATE_ROOT="$SMOKE" "$EXE_OUT" >/dev/null 2>&1 &
    pid=$!
    trap 'kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true' EXIT
    sleep 10
    kill -0 "$pid" 2>/dev/null
) || fail "单 exe 启动即退出"
log "  启动 10 秒未崩溃 ✓"

# ③ 关键：缓存里真的出现了工具（证明尾部资源被解开）
EXPECT="$SMOKE/cache/platform-tools/adb.exe"
[ -f "$EXPECT" ] || fail "首次启动未展开随包工具（期望 $EXPECT）"
[ -f "$SMOKE/cache/scrcpy/scrcpy.exe" ] || fail "首次启动未展开 scrcpy"
log "  随包工具已展开 ✓（$(find "$SMOKE/cache" -type f | wc -l) 个文件）"

# ④ 用展开后的工具做体检（再次启动应命中缓存、不重复展开）
CHECK=$( env PATH="$CLN_PATH" KUN_STATE_ROOT="$SMOKE" "$EXE_OUT" tools check 2>&1 )
echo "$CHECK" | grep -q '"adb":true' || fail "展开后的工具不可用：$CHECK"
log "  展开后工具体检 ✓（$CHECK）"

# ── [6] 收尾 ─────────────────────────────────────────────────────────────────
log "[6/6] 收尾"
rm -rf "$SMOKE"
SHA=$(sha256sum "$EXE_OUT" | awk '{print $1}')
MD5=$(md5sum "$EXE_OUT" | awk '{print $1}')
echo "$SHA  $(basename "$EXE_OUT")" > "$OUT_DIR/$(basename "${EXE_OUT%.exe}")-SHA256.txt"

echo ""
echo "============================================================"
echo "  构建完成（单文件 exe）"
echo "============================================================"
echo "  文件  : ${EXE_OUT#$ROOT_DIR/}"
echo "  大小  : $(du -h "$EXE_OUT" | cut -f1)（$(stat -c%s "$EXE_OUT") 字节）"
echo "  MD5   : $MD5"
echo "  SHA256: $SHA"
echo ""
echo "  用法  : 双击即用。首次运行会把 adb / fastboot / scrcpy"
echo "          展开到 %LOCALAPPDATA%\\KunClientState\\cache\\"
echo "============================================================"
echo ""
echo "=== BUILD_SINGLE_DONE ==="
