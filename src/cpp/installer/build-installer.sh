#!/usr/bin/env bash
# ─────────────────────────────────────────────────────────────────────────────
#  build-installer.sh —— 产出 KunClient-Setup-<版本>.exe（原生单文件安装器）
#
#  为什么不用 NSIS / 7z：
#    · 用户明确拒绝 7z（任何形式：7z SFX / .7z 包 / 调 7z.exe 都不行）。
#    · 本机 makensis.exe 会被杀软在**写入时删除**，NSIS 这条路物理上走不通。
#  所以安装器是自己写的 Win32 程序（src/cpp/installer/），payload 用 zstd 压缩后
#  追加到 stub 末尾。安装器本身完全静态链接，只依赖系统 DLL —— 干净机器双击即跑。
#
#  这个脚本只做「编排」：编 stub → 找 payload → 调 kc-installer-pack 打包 → 校验。
#  容器格式 / 命令行 / zip-slip 防护的说明见 installer/installer_main.cpp 文件头。
#
#  用法：
#    ./build-installer.sh                       # 用现有构建目录里的 stub + dist-static 的主程序
#    ./build-installer.sh --build               # 先跑 ninja 编 stub（不重编主程序）
#    ./build-installer.sh --payload <exe>       # 显式指定要装进包里的主程序
#    ./build-installer.sh --level 12            # zstd 级别（默认 19；12 快 6 倍，体积差 ~1%）
#    ./build-installer.sh --build-dir build-release
#
#  产物：src/cpp/dist-static/KunClient-Setup-<ver>.exe
# ─────────────────────────────────────────────────────────────────────────────
set -uo pipefail

# 🔴 PATH 必须先修：从 PowerShell 直接 `bash build-installer.sh` 时，PATH 里只有
#    Windows 目录，dirname/sed/stat 全部 command not found（build-static.sh 同款坑）。
export PATH="/usr/bin:/bin:/e/msys64/ucrt64/bin:/e/msys64/mingw64/bin:$PATH"

# 脚本在 src/cpp/installer/，而工程根是 src/cpp（kc/version.h、resources/、
# dist-static/ 都在上一层）。所以 SRC_DIR 要往上走一级 —— 直接取脚本目录会把
# 后面所有路径都算错。
SRC_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIST_DIR="$SRC_DIR/dist-static"
# adb/fastboot 与 scrcpy 随包（2026-11-08）：首启不再从云端下载。
PLATFORM_TOOLS_DIR="$SRC_DIR/resources/platform-tools"
SCRCPY_DIR="$SRC_DIR/resources/scrcpy"
BUILD_DIR=""
DO_BUILD=0
LEVEL=19
PAYLOAD=""

log()  { printf '\033[36m[%s]\033[0m %s\n' "$(date +%H:%M:%S)" "$*"; }
warn() { printf '\033[33m[%s] ⚠️  %s\033[0m\n' "$(date +%H:%M:%S)" "$*"; }
fail() { printf '\033[31m[错误]\033[0m %s\n' "$*" >&2; exit 1; }

while [ $# -gt 0 ]; do
    case "$1" in
        --build)      DO_BUILD=1 ;;
        --payload)    PAYLOAD="${2:-}"; shift ;;
        --level)      LEVEL="${2:-19}"; shift ;;
        --build-dir)  BUILD_DIR="${2:-}"; shift ;;
        -h|--help)    sed -n '2,20p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) fail "无法识别的参数：$1（用 --help 看用法）" ;;
    esac
    shift
done

# ── 版本号：唯一真源 kc/version.h（与 set-version.js 同一落点）─────────────
VER=$(grep -oP 'kVersionString = "\K[0-9.]+' "$SRC_DIR/kc/version.h" | head -1)
[ -n "$VER" ] || fail "读不到版本号（$SRC_DIR/kc/version.h）"

# ── 找构建目录（build-static-min 优先：它是 build-static.sh 的产物目录；
#    此前 build-release 排第一，2026-11-16 留下的陈旧 stub 会把旧安装程序打进包，
#    导致发版后修复完全不生效——安装器拿的其实是上一版二进制）───────────────
if [ -z "$BUILD_DIR" ]; then
    for candidate in build-static-min build-static build-release build build-verify build-instcheck; do
        if [ -f "$SRC_DIR/$candidate/build.ninja" ]; then BUILD_DIR="$SRC_DIR/$candidate"; break; fi
    done
fi
[ -n "$BUILD_DIR" ] && [ -f "$BUILD_DIR/build.ninja" ] \
    || fail "找不到已配置的构建目录。先跑一次 ./build-release.sh 或 cmake -B build-release"

NINJA="/e/msys64/mingw64/bin/ninja.exe"
[ -x "$NINJA" ] || NINJA="/e/msys64/ucrt64/bin/ninja.exe"
[ -x "$NINJA" ] || NINJA="$(command -v ninja || true)"
[ -n "$NINJA" ] || fail "找不到 ninja"

# ── ① 编 stub 与打包工具 ────────────────────────────────────────────────────
STUB="$BUILD_DIR/installer/KunClient-Setup-stub.exe"
PACK="$BUILD_DIR/installer/kc-installer-pack.exe"
if [ "$DO_BUILD" = "1" ] || [ ! -x "$STUB" ] || [ ! -x "$PACK" ]; then
    log "编译安装器 stub 与打包工具"
    ( cd "$BUILD_DIR" && "$NINJA" kc-installer-stub kc-installer-pack ) \
        || fail "编译失败（ninja kc-installer-stub kc-installer-pack）"
fi
[ -x "$STUB" ] || fail "找不到 stub：$STUB"
[ -x "$PACK" ] || fail "找不到打包工具：$PACK"

# ── ② 找要装进去的主程序 ────────────────────────────────────────────────────
if [ -z "$PAYLOAD" ]; then
    for candidate in "$DIST_DIR/KunClient-$VER.exe" "$DIST_DIR/KunClient.exe"; do
        if [ -f "$candidate" ]; then PAYLOAD="$candidate"; break; fi
    done
fi
[ -n "$PAYLOAD" ] && [ -f "$PAYLOAD" ] || fail \
"找不到要打包的主程序（试过 dist-static/KunClient-$VER.exe 与 dist-static/KunClient.exe）。
 先跑 ./build-static.sh 或 ./build-release.sh 产出主程序，再用 --payload <path> 指定。"

[ -d "$PLATFORM_TOOLS_DIR" ] \
    || fail "找不到随包平台工具目录：$PLATFORM_TOOLS_DIR（缺 adb.exe/fastboot.exe）"
[ -d "$SCRCPY_DIR" ] \
    || fail "找不到随包 scrcpy 目录：$SCRCPY_DIR（投屏将退回云端下载）"
PT_COUNT=$(find "$PLATFORM_TOOLS_DIR" -maxdepth 1 -type f | wc -l)
[ "$PT_COUNT" -ge 4 ] \
    || fail "platform-tools 文件数异常：$PT_COUNT（预期 4：adb.exe/fastboot.exe/两个 DLL）"
[ -f "$PLATFORM_TOOLS_DIR/adb.exe" ] && [ -f "$PLATFORM_TOOLS_DIR/fastboot.exe" ] \
    || fail "platform-tools 缺少 adb.exe 或 fastboot.exe"
SCRCPY_COUNT=$(find "$SCRCPY_DIR" -type f | wc -l)
[ "$SCRCPY_COUNT" -ge 10 ] \
    || fail "scrcpy 文件数异常：$SCRCPY_COUNT（预期 >=10）"
[ -s "$SCRCPY_DIR/scrcpy.exe" ] || fail "scrcpy 缺少 scrcpy.exe 或文件为空"

# ── 第三方许可证随包（2026-11-17）─────────────────────────────────────────
#  Qt LGPL-3.0 / FFmpeg LGPL-2.1+ / platform-tools / scrcpy 的分发前提是许可证文本随包。
#  3.0.0 的发行说明宣称「随包附带」，但安装包里其实没有 —— 本轮补上：
#  许可证从仓库根的 THIRD_PARTY-NOTICES*.txt 复制到临时目录再打进包，
#  安装后落在 <安装目录>/licenses/，不进主仓库、不随源码重复。
ROOT_DIR="$(cd "$SRC_DIR/../.." && pwd)"   # src/cpp 往上两级 = 仓库根
LICENSES_STAGE="$ROOT_DIR/.runtime/licenses"
rm -rf "$LICENSES_STAGE"
mkdir -p "$LICENSES_STAGE"
for f in THIRD_PARTY-NOTICES.txt THIRD_PARTY-NOTICES-GPL-3.0.txt THIRD_PARTY-NOTICES-LGPL-3.0.txt THIRD_PARTY-NOTICES-LGPL-2.1.txt; do
    [ -s "$ROOT_DIR/$f" ] || fail "随包许可证缺失：$ROOT_DIR/$f"
    cp -f "$ROOT_DIR/$f" "$LICENSES_STAGE/$f" || fail "复制许可证失败：$ROOT_DIR/$f"
done
LIC_COUNT=$(find "$LICENSES_STAGE" -maxdepth 1 -type f | wc -l)
[ "$LIC_COUNT" -ge 4 ] || fail "随包许可证应为 4 个文件，实际 $LIC_COUNT 个"
LIC_BYTES=$(find "$LICENSES_STAGE" -maxdepth 1 -type f -printf '%s\n' | awk '{s+=$1} END{print s+0}')

mkdir -p "$DIST_DIR"
OUTPUT="$DIST_DIR/KunClient-Setup-$VER.exe"

# 文件大小：**不能**用 `stat -c %s` —— 本机 MSYS2 的 stat 没有 -c（实测
# "stat: command not found"，那是 coreutils 版才有）。用 wc -c 代替，可移植。
file_size() { wc -c < "$1" 2>/dev/null | tr -d ' '; }
PAYLOAD_BYTES=$(file_size "$PAYLOAD")
PT_BYTES=$(find "$PLATFORM_TOOLS_DIR" -type f -printf '%s\n' | awk '{s+=$1} END{print s+0}')
SCRCPY_BYTES=$(find "$SCRCPY_DIR" -type f -printf '%s\n' | awk '{s+=$1} END{print s+0}')
: "${PAYLOAD_BYTES:=0}"
: "${PT_BYTES:=0}"
: "${SCRCPY_BYTES:=0}"

log "版本 $VER"
log "主程序：$PAYLOAD（$(( PAYLOAD_BYTES / 1048576 )) MB）"
log "平台工具：$PLATFORM_TOOLS_DIR（$PT_COUNT 个文件，$(( PT_BYTES / 1048576 )) MB）"
log "投屏 scrcpy：$SCRCPY_DIR（$SCRCPY_COUNT 个文件，$(( SCRCPY_BYTES / 1048576 )) MB）"
log "第三方许可证：$LICENSES_STAGE（$LIC_COUNT 个文件，$(( LIC_BYTES / 1024 )) KB）"
log "输出：$OUTPUT"

# ── ③ 打包 ──────────────────────────────────────────────────────────────────
rm -f "$OUTPUT"
"$PACK" --stub "$STUB" --output "$OUTPUT" \
        --exe "$PAYLOAD" \
        --dir "platform-tools=$PLATFORM_TOOLS_DIR" \
        --dir "scrcpy=$SCRCPY_DIR" \
        --dir "licenses=$LICENSES_STAGE" \
        --level "$LEVEL" \
    || fail "打包失败（kc-installer-pack 的报错见上）"

[ -f "$OUTPUT" ] || fail "打包命令成功但产物不存在：$OUTPUT"

# ── ④ 汇总 ──────────────────────────────────────────────────────────────────
OUT_BYTES=$(file_size "$OUTPUT")
: "${OUT_BYTES:=0}"
OUT_MB=$(( OUT_BYTES / 1048576 ))
RAW_MB=$(( (PAYLOAD_BYTES + PT_BYTES + SCRCPY_BYTES) / 1048576 ))
RATIO=$(( RAW_MB > 0 ? OUT_MB * 100 / RAW_MB : 0 ))

echo ""
echo "========================================"
echo "  安装器构建完成"
echo "========================================"
echo "  文件: $OUTPUT"
echo "  体积: ${OUT_MB} MB（原始 ${RAW_MB} MB，压缩率 ${RATIO}%）"
echo "  随包: platform-tools ${PT_BYTES} B / scrcpy ${SCRCPY_BYTES} B / licenses ${LIC_BYTES} B"
# 🔴 校验和优先用 Windows 自带的 certutil：本机 MSYS2 的 md5sum 有时不在 PATH 里
#   （实测 "md5sum: command not found"），而 certutil 跟着 Windows 一定存在。
#   两者都没有就跳过 —— 打印不出 md5 不该让构建**失败**。
if command -v md5sum >/dev/null 2>&1; then
    echo "  MD5 : $(md5sum "$OUTPUT" | cut -d' ' -f1)"
elif command -v certutil >/dev/null 2>&1; then
    echo "  MD5 : $(certutil -hashfile "$(cygpath -w "$OUTPUT" 2>/dev/null || echo "$OUTPUT")" MD5 2>/dev/null | sed -n '2p' | tr -d ' \r')"
else
    warn "找不到 md5sum / certutil，跳过 MD5 打印"
fi
echo ""
echo "  行为：双击 = 安装向导；/S = 静默安装；/D=<路径> = 指定目录（必须是最后一个参数）"
echo "  默认安装到 %LOCALAPPDATA%\\Programs\\KunClient，免管理员权限。"
echo "  卸载：安装目录里的 uninstall.exe（只删程序，保留用户配置）。"
echo ""

# 体积异常时提醒（不失败）：随包只有 platform-tools + scrcpy，Setup 应明显小于旧的完整资源包。
if [ "$OUT_MB" -gt 60 ]; then
    warn "产物 ${OUT_MB} MB，比预期大不少。"
    warn "主程序若是 UPX 加壳版，压缩率会很低 —— 考虑改用未加壳的主程序作 payload。"
fi
exit 0
