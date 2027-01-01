#!/usr/bin/env bash
# ─────────────────────────────────────────────────────────────────────────────
#  KunClient Rust — **C++ 风格平铺包**
#
#  与 build-release.sh 的区别只有「产物形态」：
#    · C++ 版 dist/ 是**平铺**的：KunClient.exe 直接在根目录，旁边就是
#      platform-tools/、scrcpy/、一堆 DLL；
#    · 那个形态下，工具必须是 **exe 同级目录** 才能被找到。
#
#  本脚本产出：
#    dist-cpp/KunClient-Rust-flat-<日期>/
#        KunClient.exe          ← kun-ui.exe 改名（入口名与 C++ 版一致）
#        kunclient-cli.exe      ← CLI 备用（busybox 已内置，保留便于脚本调用）
#        kun-server.exe
#        kun-website.exe
#        platform-tools/        ← adb / fastboot / 两个 DLL
#        scrcpy/                ← 投屏
#        assets/                ← 驱动、固件目录
#        DISCLAIMER.md / LICENSE / THIRD_PARTY-NOTICES*.txt / 版本说明.txt
#
#  与 build-release.sh 相同的能力：strip、UPX、依赖闭包闸门、脱环境实测。
#
#  用法：
#    ./build-release-flat.sh              # 全量
#    ./build-release-flat.sh --no-upx     # 不压缩（排查崩溃用）
#    ./build-release-flat.sh --no-build   # 跳过 cargo build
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
# 保留 Windows 系统目录：windres/子进程启动都依赖它（缺了会报 Permission denied）。
export PATH="$MINGW_BIN:${WIN_HOME:+$WIN_HOME/.cargo/bin}:$HOME/.cargo/bin:/usr/bin:/bin:/c/Windows/System32:/c/Windows"
export MSYSTEM=MINGW64

CARGO_BIN="${CARGO_BIN:-}"
if [ -z "$CARGO_BIN" ]; then
    if command -v cargo.exe >/dev/null 2>&1; then
        CARGO_BIN="$(command -v cargo.exe)"
    elif [ -n "$WIN_HOME" ] && [ -x "$WIN_HOME/.cargo/bin/cargo.exe" ]; then
        CARGO_BIN="$WIN_HOME/.cargo/bin/cargo.exe"
    fi
fi

UPX_BIN="${UPX_BIN:-$MINGW_BIN/upx.exe}"
if [ ! -x "$UPX_BIN" ] && [ -x "$MSYS_ROOT/ucrt64/bin/upx.exe" ]; then
    UPX_BIN="$MSYS_ROOT/ucrt64/bin/upx.exe"
fi

STRIP=1
UPX=1
DO_BUILD=1
for arg in "$@"; do
    case "$arg" in
        --no-strip) STRIP=0 ;;
        --no-upx)   UPX=0 ;;
        --no-build) DO_BUILD=0 ;;
        -h|--help)  sed -n '2,32p' "${BASH_SOURCE[0]}"; exit 0 ;;
        *) echo "未知参数：$arg（--help 查看用法）" >&2; exit 2 ;;
    esac
done

log()  { printf '\033[36m[%s]\033[0m %s\n' "$(date +%H:%M:%S)" "$*"; }
warn() { printf '\033[33m[警告]\033[0m %s\n' "$*"; }
fail() { printf '\033[31m[错误]\033[0m %s\n' "$*" >&2; exit 1; }

[ -x "$CARGO_BIN" ] || fail "找不到 cargo（设 CARGO_BIN 或把 ~/.cargo/bin 加进 PATH）"
[ -x "$MINGW_BIN/dlltool.exe" ] || fail "找不到 dlltool：$MINGW_BIN/dlltool.exe"

VERSION="$(grep -m1 -E '^version[[:space:]]*=' "$SRC_DIR/Cargo.toml" | sed -E 's/.*"(.*)".*/\1/')"
[ -n "$VERSION" ] || fail "读不出 Cargo.toml 的 version"
CHANNEL="${KUN_CHANNEL:-free}"
[[ "$CHANNEL" =~ ^[A-Za-z0-9][A-Za-z0-9_-]*$ ]] || fail "无效的发布渠道：$CHANNEL"
SOURCE_URL="${KUN_SOURCE_URL:-https://github.com/Xiaokunovo/KunClient}"
SOURCE_URL_2="${KUN_SOURCE_URL_2:-https://gitee.com/Xiaokunovoawa/kun-client}"
DATE="$(date +%Y%m%d)"

# 平铺包放独立目录，避免和 build-release.sh 的分层包混在一起。
PKG_NAME="KunClient-Rust-flat-${VERSION}-${CHANNEL}-${DATE}"
DIST_ROOT="$SRC_DIR/dist-cpp"
PKG_DIR="$DIST_ROOT/$PKG_NAME"
ZIP_PATH="$DIST_ROOT/$PKG_NAME.zip"

log "版本 $VERSION · 渠道 $CHANNEL · 形态 flat（C++ 风格）· 打包名 $PKG_NAME"

# ── [1] cargo build ──────────────────────────────────────────────────────────
if [ "$DO_BUILD" = "1" ]; then
    log "[1/7] cargo build --release"
    ( cd "$SRC_DIR" && "$CARGO_BIN" build --release \
        -p kun-cli -p kun-ui -p kun-server -p kun-website ) || fail "cargo build 失败"
else
    log "[1/7] 跳过构建（--no-build）"
fi

REL_DIR="$SRC_DIR/target/release"
for exe in kunclient-cli.exe kun-ui.exe kun-server.exe kun-website.exe; do
    [ -f "$REL_DIR/$exe" ] || fail "构建产物缺失：$REL_DIR/$exe"
done

# ── [2] 平铺组包 ─────────────────────────────────────────────────────────────
log "[2/7] 平铺组包 → ${PKG_DIR#$ROOT_DIR/}"
rm -rf "$PKG_DIR"
mkdir -p "$PKG_DIR"

# 🔴 kun-ui.exe 改名成 KunClient.exe：与 C++ 版入口名一致，
#    快捷方式、安装器、用户习惯都按这个名字走。busybox 行为不受影响。
cp -f "$REL_DIR/kun-ui.exe"        "$PKG_DIR/KunClient.exe"
cp -f "$REL_DIR/kunclient-cli.exe" "$PKG_DIR/kunclient-cli.exe"
cp -f "$REL_DIR/kun-server.exe"    "$PKG_DIR/kun-server.exe"
cp -f "$REL_DIR/kun-website.exe"   "$PKG_DIR/kun-website.exe"

# 便携工具：直接铺成 exe 同级的 platform-tools/ 与 scrcpy/，
# 与 C++ 版完全一致；ToolsPaths::detect() 第一条就查这里。
PREV="$(ls -d "$SRC_DIR"/dist/KunClient-Rust-*-${CHANNEL}-* 2>/dev/null \
    | while read -r d; do [ -d "$d/bin/assets" ] && echo "$d"; done | sort | tail -1)"
[ -n "$PREV" ] || warn "没找到分层包可继承 assets（先跑一次 build-release.sh）"

if [ -n "$PREV" ] && [ -d "$PREV/bin/assets" ]; then
    log "  继承 assets：$(basename "$PREV")/bin/assets"
    cp -a "$PREV/bin/assets" "$PKG_DIR/assets"

    # 解出平台工具到平铺位置
    for pair in "tools:platform-tools" "scrcpy:scrcpy"; do
        z="${pair%%:*}"; target="${pair##*:}"
        zf="$PKG_DIR/assets/$z.zip"
        [ -f "$zf" ] || continue
        mkdir -p "$PKG_DIR/$target"
        ( cd "$PKG_DIR/$target" && unzip -oq "$zf" ) || warn "解压 $z.zip 失败"
        # zip 里带一层版本目录时摊平（scrcpy-win64-v3.1/ 这类）
        if [ ! -f "$PKG_DIR/$target/adb.exe" ] && [ ! -f "$PKG_DIR/$target/scrcpy.exe" ]; then
            inner="$(find "$PKG_DIR/$target" -mindepth 1 -maxdepth 1 -type d | head -1)"
            [ -n "$inner" ] && { mv "$inner"/* "$PKG_DIR/$target/" 2>/dev/null; rmdir "$inner" 2>/dev/null; }
        fi
        n=$(find "$PKG_DIR/$target" -type f | wc -l)
        log "  $z.zip → $target/（$n 个文件）"
    done
    # 平铺包不再需要 assets/ 里的 zip 副本
    rm -f "$PKG_DIR/assets/tools.zip" "$PKG_DIR/assets/scrcpy.zip"
fi

[ -f "$PKG_DIR/platform-tools/adb.exe" ] \
    || warn "platform-tools/adb.exe 不存在 —— 平铺包必须随带 adb"
[ -f "$PKG_DIR/scrcpy/scrcpy.exe" ] \
    || warn "scrcpy/scrcpy.exe 不存在 —— 首次投屏会走云端下载"

# 文档与许可证
copy_first() {
    local name="$1"
    for base in "$SRC_DIR" "$ROOT_DIR"; do
        [ -f "$base/$name" ] && { cp -f "$base/$name" "$PKG_DIR/$name"; return 0; }
    done
    return 1
}
for f in LICENSE DISCLAIMER.md README.md SECURITY.md OPENSOURCE_REPORT.md PORTING.md CLOUD-SETUP.md \
         THIRD_PARTY-NOTICES.txt THIRD_PARTY-NOTICES-RUST.md \
         THIRD_PARTY-NOTICES-GPL-3.0.txt THIRD_PARTY-NOTICES-LGPL-2.1.txt \
         THIRD_PARTY-NOTICES-LGPL-3.0.txt THIRD_PARTY-NOTICES-COPIED-CODE.md; do
    copy_first "$f" || warn "缺少文档 $f"
done
[ -f "$PKG_DIR/LICENSE" ] || fail "缺少 LICENSE —— 不符合分发条件"
[ -f "$PKG_DIR/DISCLAIMER.md" ] || fail "缺少 DISCLAIMER.md —— 免责声明必须随包"


# 合规闸门：与分层包同一判据（代码里不许再有 FRP 清除命令）
FRP_HITS="$(perl -ne '
    my @lits;
    while (/"((?:[^"\\]|\\.)*)"/g) { push @lits, $1 }
    my $joined = join(" ", @lits);
    if ($joined =~ /\berase\b/i && $joined =~ /\bfrp\b/i) { print "$ARGV:$.:$_" }
' $(find "$SRC_DIR/crates" -name '*.rs' -not -path '*/target/*' -not -path '*/tests/*' 2>/dev/null) 2>/dev/null || true)"
[ -z "$FRP_HITS" ] || { echo "$FRP_HITS" >&2; fail "代码里仍有 FRP 清除命令（见 docs/COMPLIANCE.md §3.1）"; }
log "  合规闸门 ✓"

# ── [3] strip ────────────────────────────────────────────────────────────────
if [ "$STRIP" = "1" ]; then
    log "[3/7] strip"
    for exe in "$PKG_DIR"/*.exe; do
        "$MINGW_BIN/strip.exe" "$exe" 2>/dev/null || true
    done
else
    log "[3/7] 跳过 strip"
fi

# ── [4] UPX ──────────────────────────────────────────────────────────────────
PACK_INFO="未压缩"
if [ "$UPX" = "1" ] && [ -x "$UPX_BIN" ]; then
    log "[4/7] UPX --best --lzma"
    before=$(du -sk "$PKG_DIR" | cut -f1)
    # 只压顶层 exe：platform-tools / scrcpy 是外部程序，压了起不来也易被误报。
    "$UPX_BIN" --best --lzma --quiet "$PKG_DIR"/*.exe || fail "UPX 压缩失败"
    after=$(du -sk "$PKG_DIR" | cut -f1)
    PACK_INFO="UPX --best --lzma（$(( before / 1024 ))MB → $(( after / 1024 ))MB）"
    log "  $PACK_INFO"
else
    log "[4/7] 跳过 UPX"
fi

# ── [5] 依赖闭包闸门 ─────────────────────────────────────────────────────────
log "[5/7] 依赖闭包闸门"
DEP_CHECK="$ROOT_DIR/tools/check-package-deps.py"
PYTHON_BIN=""
for cand in "$MSYS_ROOT/mingw64/bin/python.exe" "$MSYS_ROOT/usr/bin/python3.exe" python python3; do
    command -v "$cand" >/dev/null 2>&1 && { PYTHON_BIN="$cand"; break; }
done
if [ -f "$DEP_CHECK" ] && [ -n "$PYTHON_BIN" ]; then
    "$PYTHON_BIN" "$DEP_CHECK" "$PKG_DIR" || fail "依赖闭包不完整"
else
    warn "跳过闸门（缺 python 或脚本）"
fi

# ── [6] 脱环境实测 ───────────────────────────────────────────────────────────
log "[6/7] 脱环境实测（PATH 剔除 mingw64 / cargo）"
CLN_PATH=$(echo "$PATH" | tr ':' '\n' \
    | grep -v 'msys64/mingw64/bin' | grep -v '\.cargo/bin' | grep -v '^/mingw64/bin$' \
    | paste -sd: -)
case ":$CLN_PATH:" in
    *':/c/Windows/System32:'*) ;;
    *) CLN_PATH="/c/Windows/System32:/c/Windows:$CLN_PATH" ;;
esac

CLI_OUT=$( env PATH="$CLN_PATH" "$PKG_DIR/kunclient-cli.exe" --version 2>&1 )
echo "$CLI_OUT" | grep -q '"version"' || fail "kunclient-cli.exe 无法运行：$CLI_OUT"
log "  kunclient-cli.exe ✓"

# 关键验证：平铺布局下 exe 同级 platform-tools 必须被认出来。
CHECK_OUT=$( env PATH="$CLN_PATH" KUN_STATE_ROOT="$PKG_DIR/.smoke-state" \
    "$PKG_DIR/kunclient-cli.exe" tools check 2>&1 )
echo "$CHECK_OUT" | grep -q '"adb":true' \
    || fail "平铺布局未识别到同级 platform-tools：$CHECK_OUT"
log "  exe 同级工具识别 ✓（$CHECK_OUT）"

SMOKE_STATE="$(mktemp -d "$DIST_ROOT/.smoke.XXXXXXXX")" || fail "无法创建冒烟目录"
(
    cd "$PKG_DIR" || exit 1
    env PATH="$CLN_PATH" KUN_STATE_ROOT="$SMOKE_STATE" "$PKG_DIR/KunClient.exe" >/dev/null 2>&1 &
    pid=$!
    trap 'kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true' EXIT
    sleep 8
    kill -0 "$pid" 2>/dev/null
) || fail "KunClient.exe 在纯净环境下启动即退出"
log "  KunClient.exe 启动 8 秒未崩溃 ✓"
rm -rf "$SMOKE_STATE" "$PKG_DIR/.smoke-state"

# ── [7] 版本说明 + zip ───────────────────────────────────────────────────────
log "[7/7] 版本说明 + 打包"
cat > "$PKG_DIR/版本说明.txt" <<EOF
KunClient Rust ${VERSION} · ${CHANNEL} 渠道 · ${DATE} 构建 · 平铺包（C++ 风格）
================================================================

运行入口：KunClient.exe（与 C++ 版同名，可直接替换）
  · KunClient.exe 是 busybox：无参数启动界面，带参数等同 CLI。
  · kunclient-cli.exe 单独保留，供外部脚本按文件名调用。

----------------------------------------------------------------
布局（与 C++ 版 dist/ 一致）
----------------------------------------------------------------

  KunClient.exe          主程序
  platform-tools/        adb / fastboot（程序直接从这里取，无需安装）
  scrcpy/                投屏
  assets/                驱动、固件目录

工具查找顺序：exe 同级 platform-tools/ → %LOCALAPPDATA% 缓存 → PATH。
平铺包把工具放在第一顺位，所以解压即用，不需要安装器铺缓存。

----------------------------------------------------------------
开源许可与源码
----------------------------------------------------------------

本程序以 GNU General Public License v3.0 发布（GPL-3.0-only）。
完整许可证见随包 LICENSE 与 THIRD_PARTY-NOTICES-GPL-3.0.txt。

GPLv3 §6：本版本源码地址
  ${SOURCE_URL}
  ${SOURCE_URL_2}   （镜像）

使用前请完整阅读随包 DISCLAIMER.md（免责声明）。

----------------------------------------------------------------
构建信息
----------------------------------------------------------------

  压缩方式：${PACK_INFO}
  MD5（KunClient.exe）：$(md5sum "$PKG_DIR/KunClient.exe" | awk '{print $1}')
  文件数：$(find "$PKG_DIR" -type f | wc -l)

  exe 清单：
$(for exe in "$PKG_DIR"/*.exe; do printf '    %-22s %d 字节\n' "$(basename "$exe")" "$(stat -c%s "$exe")"; done)
EOF

rm -f "$ZIP_PATH"
ZIP_OK=0
# 三个回退：zip 命令 → Python zipfile → PowerShell。
# 🔴 Python 放在 PowerShell 之前：PowerShell 的 Compress-Archive 在路径含中文/空格时
#    会静默失败（实测本机 zip 未安装、Compress-Archive 回退也没生效，构建直接中止）。
if command -v zip >/dev/null 2>&1; then
    ( cd "$DIST_ROOT" && zip -qr "$(basename "$ZIP_PATH")" "$PKG_NAME" ) && ZIP_OK=1
fi
if [ "$ZIP_OK" != "1" ] && [ -n "$PYTHON_BIN" ]; then
    "$PYTHON_BIN" - "$PKG_DIR" "$ZIP_PATH" <<'PY' && ZIP_OK=1
import os, sys, zipfile
src, dst = sys.argv[1], sys.argv[2]
base = os.path.dirname(src)
with zipfile.ZipFile(dst, "w", zipfile.ZIP_DEFLATED, compresslevel=6) as z:
    for root, _dirs, files in os.walk(src):
        for f in files:
            full = os.path.join(root, f)
            z.write(full, os.path.relpath(full, base))
PY
fi
if [ "$ZIP_OK" != "1" ] && command -v powershell.exe >/dev/null 2>&1; then
    WIN_ZIP="$(echo "$ZIP_PATH" | sed -E 's#^/([A-Za-z])/#\1:/#')"
    WIN_PKG="$(echo "$PKG_DIR" | sed -E 's#^/([A-Za-z])/#\1:/#')"
    powershell.exe -NoProfile -Command \
        "Compress-Archive -Path '$(echo "$WIN_PKG" | sed 's#/#\\#g')' -DestinationPath '$(echo "$WIN_ZIP" | sed 's#/#\\#g')' -CompressionLevel Optimal -Force" \
        >/dev/null 2>&1 && ZIP_OK=1
fi
[ "$ZIP_OK" = "1" ] || fail "zip 打包失败（zip / python / powershell 都不可用）"

MD5_ZIP=$(md5sum "$ZIP_PATH" | awk '{print $1}')
SHA_ZIP=$(sha256sum "$ZIP_PATH" | awk '{print $1}')
echo "$SHA_ZIP  $(basename "$ZIP_PATH")" > "$DIST_ROOT/$PKG_NAME-SHA256.txt"

echo ""
echo "============================================================"
echo "  构建完成（平铺 / C++ 风格）"
echo "============================================================"
echo "  目录  : ${PKG_DIR#$ROOT_DIR/}"
echo "  压缩包: ${ZIP_PATH#$ROOT_DIR/}"
echo "  体积  : $(du -sh "$PKG_DIR" | cut -f1)（zip $(du -h "$ZIP_PATH" | cut -f1)）"
echo "  压缩  : $PACK_INFO"
echo "  MD5   : KunClient.exe $(md5sum "$PKG_DIR/KunClient.exe" | awk '{print $1}')"
echo "          zip           $MD5_ZIP"
echo "  SHA256: $SHA_ZIP"
echo "============================================================"
echo ""
log "顶层内容："
find "$PKG_DIR" -maxdepth 1 -mindepth 1 -printf '  %f\n' | sort

echo "=== BUILD_FLAT_DONE ==="
