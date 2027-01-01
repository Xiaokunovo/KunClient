#!/usr/bin/env bash
# ─────────────────────────────────────────────────────────────────────────────
#  KunClient Rust — Release 构建 + 部署脚本（MSYS2 MinGW64）
#
#  对齐 src/cpp/build-release.sh 的打包流程，产物形态保持 Rust 版现状：
#    dist/KunClient-Rust-<版本>-<日期>/bin/*.exe  +  assets/（工具/驱动/固件）
#
#  做什么：
#    1. cargo build --release（kun-cli / kun-ui / kun-server / kun-website）
#    2. 组包：二进制 + assets + 文档 → dist/KunClient-Rust-<版本>-<日期>/
#    3. 把 platform-tools / scrcpy 铺进「缓存目录」形态（Rust 版查找口径，
#       见 kun-app/src/external_tools.rs::ToolsPaths::detect）
#    4. strip 调试符号（Rust release 已 strip=symbols，这步是兜底 + 统计）
#    5. UPX --best --lzma 压缩（对齐 C++；只压 exe，插件/资源不压）
#    6. 依赖闭包闸门（tools/check-package-deps.py，判据是「包内有没有」）
#    7. 脱环境实测：PATH 剔除 mingw64 + cargo，验证 exe 真能起来
#    8. 打 zip + md5
#
#  用法：
#    ./build-release.sh                  # 全量：构建 + 组包 + strip + UPX + 校验 + zip
#    ./build-release.sh --no-strip       # 保留调试符号（排查崩溃用）
#    ./build-release.sh --no-upx         # 不压缩（排查崩溃建议：栈回溯才是真实地址）
#    ./build-release.sh --no-build       # 跳过 cargo build，用现有 target/release
#    ./build-release.sh --clean          # 先 cargo clean 再全量
# ─────────────────────────────────────────────────────────────────────────────
set -uo pipefail

SRC_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SRC_DIR/../.." && pwd)"

# ── 工具链定位 ───────────────────────────────────────────────────────────────
# ⚠️ MSYS2 的 mingw64 必须在 PATH 最前面：
#    · windows-result / getrandom 等 crate 走 raw-dylib 链接，需要 dlltool.exe；
#    · kun-ui/build.rs 用 windres 嵌图标，而 windres 预处理阶段会 popen 一个
#      外部预处理器（gcc）—— 只给 windres 绝对路径不够。
#    缺了会报 `failed to add native library ...kernel32.dll_imports.lib`，
#    看起来像链接器坏了，其实是找不到 dlltool/gcc。
MSYS_ROOT="${MSYS_ROOT:-/e/msys64}"
MINGW_BIN="$MSYS_ROOT/mingw64/bin"
# PATH 必须保留 Windows 系统目录：windres 的 popen 走 CreateProcess，
# 找不到 cmd.exe 会直接 `can't popen ... : No error` 卡死在 app.rc.obj。
#
# ⚠️ cargo 不在 MSYS 的 $HOME 下：$HOME 是 /home/<user>，而 rustup 装在
#    Windows 用户目录（/c/Users/<user>/.cargo/bin）。这里按 USERPROFILE 换算后加进 PATH。
WIN_HOME=""
if [ -n "${USERPROFILE:-}" ]; then
    WIN_HOME="/$(echo "$USERPROFILE" | sed -E 's#^([A-Za-z]):#\L\1#; s#\\#/#g')"
fi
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

# UPX：mingw64 里没有时回退 ucrt64（本机 mingw64 那份常被杀软清掉）。
UPX_BIN="${UPX_BIN:-$MINGW_BIN/upx.exe}"
if [ ! -x "$UPX_BIN" ] && [ -x "$MSYS_ROOT/ucrt64/bin/upx.exe" ]; then
    UPX_BIN="$MSYS_ROOT/ucrt64/bin/upx.exe"
fi

STRIP=1
UPX=1
DO_BUILD=1
CLEAN=0
for arg in "$@"; do
    case "$arg" in
        --no-strip) STRIP=0 ;;
        --no-upx)   UPX=0 ;;
        --no-build) DO_BUILD=0 ;;
        --clean)    CLEAN=1 ;;
        -h|--help)  sed -n '2,30p' "${BASH_SOURCE[0]}"; exit 0 ;;
        *) echo "未知参数：$arg（--help 查看用法）" >&2; exit 2 ;;
    esac
done

log()  { printf '\033[36m[%s]\033[0m %s\n' "$(date +%H:%M:%S)" "$*"; }
warn() { printf '\033[33m[警告]\033[0m %s\n' "$*"; }
fail() { printf '\033[31m[错误]\033[0m %s\n' "$*" >&2; exit 1; }

# ── 前置检查 ─────────────────────────────────────────────────────────────────
[ -x "$CARGO_BIN" ] || fail "找不到 cargo（设 CARGO_BIN 或把 ~/.cargo/bin 加进 PATH）"
[ -x "$MINGW_BIN/dlltool.exe" ] || fail "找不到 dlltool：$MINGW_BIN/dlltool.exe（raw-dylib 链接必需）"
[ -x "$MINGW_BIN/windres.exe" ] || fail "找不到 windres：$MINGW_BIN/windres.exe（图标嵌入必需）"

VERSION="$(grep -m1 -E '^version[[:space:]]*=' "$SRC_DIR/Cargo.toml" | sed -E 's/.*"(.*)".*/\1/')"
[ -n "$VERSION" ] || fail "读不出 Cargo.toml 的 version"
# 渠道名（free / beta / ...）：决定包名与 dist 目录后缀。
# 默认 free（当前线上形态），可用 KUN_CHANNEL 覆盖。
CHANNEL="${KUN_CHANNEL:-free}"
[[ "$CHANNEL" =~ ^[A-Za-z0-9][A-Za-z0-9_-]*$ ]] || fail "无效的发布渠道：$CHANNEL"
[[ "$VERSION" =~ ^[A-Za-z0-9][A-Za-z0-9.+-]*$ ]] || fail "无效的版本号：$VERSION"
# 源码地址：GPLv3 §6 要求分发二进制时提供源码获取方式，会写进版本说明。
# 仓库迁移后改这里（或发版时用 KUN_SOURCE_URL 覆盖）。
# 默认列两个（GitHub 主仓 + Gitee 镜像）：任一不可达时用户仍能拿到源码，
# 这是 GPLv3 §6 的实质要求 —— 不能给一个打不开的地址。
SOURCE_URL="${KUN_SOURCE_URL:-https://github.com/Xiaokunovo/KunClient}"
SOURCE_URL_2="${KUN_SOURCE_URL_2:-https://gitee.com/Xiaokunovoawa/kun-client}"
DATE="$(date +%Y%m%d)"
PKG_NAME="KunClient-Rust-${VERSION}-${CHANNEL}-${DATE}"
DIST_ROOT="$SRC_DIR/dist"
PKG_DIR="$DIST_ROOT/$PKG_NAME"
BIN_DIR="$PKG_DIR/bin"
ZIP_PATH="$DIST_ROOT/$PKG_NAME.zip"

log "版本 $VERSION · 渠道 $CHANNEL · 打包名 $PKG_NAME"

# ── [0] 清理 ─────────────────────────────────────────────────────────────────
if [ "$CLEAN" = "1" ]; then
    log "[0/8] --clean：cargo clean"
    ( cd "$SRC_DIR" && "$CARGO_BIN" clean ) || fail "cargo clean 失败"
fi

# ── [1] cargo build ──────────────────────────────────────────────────────────
if [ "$DO_BUILD" = "1" ]; then
    log "[1/8] cargo build --release（kun-cli / kun-ui / kun-server / kun-website）"
    ( cd "$SRC_DIR" && "$CARGO_BIN" build --release \
        -p kun-cli -p kun-ui -p kun-server -p kun-website ) \
        || fail "cargo build 失败"
else
    log "[1/8] 跳过构建（--no-build），使用现有 target/release"
fi

REL_DIR="$SRC_DIR/target/release"
for exe in kunclient-cli.exe kun-ui.exe kun-server.exe kun-website.exe; do
    [ -f "$REL_DIR/$exe" ] || fail "构建产物缺失：$REL_DIR/$exe"
done
log "构建产物：$(stat -c%s "$REL_DIR/kun-ui.exe") 字节（kun-ui.exe）"

# ── [2] 组包 ─────────────────────────────────────────────────────────────────
log "[2/8] 组包 → ${PKG_DIR#$ROOT_DIR/}"
rm -rf "$PKG_DIR"
mkdir -p "$BIN_DIR"

# 二进制：全部平铺进 bin/（kun-ui.exe 是 busybox，带参数即 CLI，
# 但仍单独给一份 kunclient-cli.exe：README 与外部脚本都按这个文件名调）。
for exe in kunclient-cli.exe kun-ui.exe kun-server.exe kun-website.exe; do
    cp -f "$REL_DIR/$exe" "$BIN_DIR/$exe"
done

# assets：从上一版产物继承（tools/drivers/firmware 等大件不随 git 走）。
# 找不到就只带二进制，并在最后警告 —— 缺 assets 时 UI 仍能起，只是没有
# 随包 adb/scrcpy，首次用会走云端下载。
#
# 🔴 只挑**目录**且真的有 bin/assets：dist 里还有同名 .zip 和 -SHA256.txt，
#    直接 `ls | tail -1` 会取到 .zip（按字典序排在目录后面），继承必然落空。
PREV=""
for pat in "KunClient-Rust-*-${CHANNEL}-*" "KunClient-Rust-*-*"; do
    PREV="$(ls -d "$DIST_ROOT"/$pat 2>/dev/null \
        | while read -r d; do
              [ -d "$d" ] && [ -d "$d/bin/assets" ] && echo "$d"
          done \
        | grep -v "$PKG_NAME" | sort | tail -1)"
    [ -n "$PREV" ] && break
done
if [ -n "$PREV" ]; then
    log "继承 assets：$(basename "$PREV")/bin/assets"
    cp -a "$PREV/bin/assets" "$BIN_DIR/assets"
    for sub in admin console website; do
        [ -d "$PREV/bin/$sub" ] && cp -a "$PREV/bin/$sub" "$BIN_DIR/$sub"
    done
else
    warn "没有上一版产物可继承 assets —— 本包不含随包 adb/scrcpy/drivers"
fi

# 控制台前端：用 `_archive/server/console/` 的**源码**覆盖继承来的副本。
#
# 🔴 为什么必须覆盖：上面的继承逻辑是「从上一版产物拷」，所以只要某一版带着
#    旧的 console.js，后续每一版都会把它一路传下去 —— 改了源码却发不出去。
#    2026-12-05 踩过：订阅 UI 已在源码里删掉，打包后包里仍是旧 JS，
#    控制台点进去仍在调已删除的 /api/v2/subscription/*，全部 404。
CONSOLE_SRC="$ROOT_DIR/_archive/server/console"
if [ -d "$CONSOLE_SRC" ]; then
    for f in console.js console.css index.html; do
        if [ -f "$CONSOLE_SRC/$f" ]; then
            mkdir -p "$BIN_DIR/console"
            cp -f "$CONSOLE_SRC/$f" "$BIN_DIR/console/$f"
        fi
    done
    log "控制台前端：已从 _archive/server/console 同步（$(stat -c%s "$BIN_DIR/console/console.js" 2>/dev/null || echo '?') 字节）"
else
    warn "找不到 $CONSOLE_SRC —— 控制台用的是继承来的旧副本"
fi

# 文档与许可证：分发 Rust 二进制 + 随包 adb(Apache-2.0)/scrcpy(Apache-2.0) 的前提。
# ⚠️ 文档分两处：LICENSE / 通用声明在仓库根，Rust 专属说明在 src/rust2。
copy_first() {
    local name="$1" dest="$2"
    for base in "$SRC_DIR" "$ROOT_DIR"; do
        if [ -f "$base/$name" ]; then
            cp -f "$base/$name" "$dest/$name"
            return 0
        fi
    done
    return 1
}
for f in LICENSE DISCLAIMER.md README.md SECURITY.md OPENSOURCE_REPORT.md PORTING.md CLOUD-SETUP.md \
         THIRD_PARTY-NOTICES.txt THIRD_PARTY-NOTICES-RUST.md \
         THIRD_PARTY-NOTICES-GPL-3.0.txt THIRD_PARTY-NOTICES-LGPL-2.1.txt \
         THIRD_PARTY-NOTICES-LGPL-3.0.txt THIRD_PARTY-NOTICES-COPIED-CODE.md; do
    copy_first "$f" "$PKG_DIR" || warn "缺少文档 $f"
done
# 合规文件：缺任一都不许发版。
# · LICENSE      —— GPLv3 分发条件
# · DISCLAIMER.md —— 用户解压即见的免责声明（以前只在官网有，包里没有）
[ -f "$PKG_DIR/LICENSE" ] || fail "缺少 LICENSE —— 不符合分发条件"
[ -f "$PKG_DIR/DISCLAIMER.md" ] || fail "缺少 DISCLAIMER.md —— 免责声明必须随包分发"
[ -f "$PKG_DIR/THIRD_PARTY-NOTICES.txt" ] || fail "缺少 THIRD_PARTY-NOTICES.txt —— 第三方组件声明必须随包"
[ -f "$PKG_DIR/THIRD_PARTY-NOTICES-RUST.md" ] || fail "缺少 THIRD_PARTY-NOTICES-RUST.md —— Rust 依赖清单必须随包"
# 🔴 复制进源码的第三方数据/移植来源声明（旧版曾含 AGPL-3.0 的 GeekFlashCore
#    内置签名，2027-01-01 已随合规整改全部移除）；声明文件本身仍须随包分发。
[ -f "$PKG_DIR/THIRD_PARTY-NOTICES-COPIED-CODE.md" ] || fail "缺少 THIRD_PARTY-NOTICES-COPIED-CODE.md —— 复制进源码的第三方数据声明必须随包"

# 合规自检：代码里不许再出现 FRP 清除的**实际命令**。
# 免责声明承诺「不提供清除 FRP 的功能」，这条闸门防止有人日后又把功能加回来
# 而忘了同步声明（这是最容易漂移的一项，见 docs/COMPLIANCE.md §6）。
#
# 🔴 判据必须精确到「fastboot 的 erase 参数里带 frp」，且不能误报：
#    · 裸 grep `erase.*frp` 会把说明性注释也算命中（合规移除后必然留注释）；
#    · 只 grep `"frp"` 又会命中分支名 `"remove-frp"`（那是拒绝分支，合法）；
#    · fastboot 命令在代码里常写成 &["erase", "frp"]（两个字面量分开），
#      所以要把一行的所有字面量拼起来再判断；
#    · **必须跳过 tests/ 目录**：合规测试文件自身就写着
#      `contains("erase") && contains("frp")`，不跳过会自我命中（实测踩过）。
FRP_HITS="$(perl -ne '
    my @lits;
    while (/"((?:[^"\\]|\\.)*)"/g) { push @lits, $1 }
    my $joined = join(" ", @lits);
    if ($joined =~ /\berase\b/i && $joined =~ /\bfrp\b/i) { print "$ARGV:$.:$_" }
' $(find "$SRC_DIR/crates" -name '*.rs' \
        -not -path '*/target/*' -not -path '*/tests/*' 2>/dev/null) 2>/dev/null || true)"
if [ -n "$FRP_HITS" ]; then
    echo "$FRP_HITS" >&2
    fail "代码里仍有 FRP 清除命令，与 DISCLAIMER.md 的承诺冲突（见 docs/COMPLIANCE.md §3.1）"
fi
log "合规闸门：未发现 FRP 清除命令 ✓"

# ── [3] 随包工具铺进「缓存目录」形态 ─────────────────────────────────────────
# Rust 版 ToolsPaths::detect() 只认 %LOCALAPPDATA%\KunClientState\cache\{platform-tools,scrcpy}，
# 不读 exe 同级目录（与 C++ 的 PlatformToolsManager 口径不同）。
# 这里把随包 zip 解到包的 cache/ 下，安装器把 cache/ 铺到 LOCALAPPDATA 即可。
#
# 🔴 包内 zip 的命名与目标目录名不一致：assets/tools.zip → cache/platform-tools/，
#    assets/scrcpy.zip → cache/scrcpy/。早期按同名推导会漏掉 adb（tools.zip 找不到）。
log "[3/8] 铺随包工具到缓存目录形态"
CACHE_DIR="$PKG_DIR/cache"
if [ -d "$BIN_DIR/assets" ]; then
    mkdir -p "$CACHE_DIR"
    # 形如 "源zip名:目标目录名"
    for pair in "tools:platform-tools" "platform-tools:platform-tools" "scrcpy:scrcpy"; do
        z="${pair%%:*}"
        target="${pair##*:}"
        zf="$BIN_DIR/assets/$z.zip"
        [ -f "$zf" ] || continue
        [ -d "$CACHE_DIR/$target" ] && [ -n "$(ls -A "$CACHE_DIR/$target" 2>/dev/null)" ] && continue
        mkdir -p "$CACHE_DIR/$target"
        ( cd "$CACHE_DIR/$target" && unzip -oq "$zf" ) || warn "解压 $z.zip 失败"
        # 扁平化：zip 里常带一层版本目录（scrcpy-win64-v3.1/）。
        # platform-tools 必须根目录下有 adb.exe（ToolsPaths 不做子目录查找）。
        if [ ! -f "$CACHE_DIR/$target/adb.exe" ] && [ ! -f "$CACHE_DIR/$target/scrcpy.exe" ]; then
            inner="$(find "$CACHE_DIR/$target" -mindepth 1 -maxdepth 1 -type d | head -1)"
            if [ -n "$inner" ]; then
                mv "$inner"/* "$CACHE_DIR/$target/" 2>/dev/null
                rmdir "$inner" 2>/dev/null
            fi
        fi
        n=$(find "$CACHE_DIR/$target" -type f | wc -l)
        log "  $z.zip → cache/$target（$n 个文件）"
    done
    [ -f "$CACHE_DIR/platform-tools/adb.exe" ] \
        || warn "cache/platform-tools/adb.exe 不存在 —— 首次用 ADB 会走云端下载"
    [ -f "$CACHE_DIR/scrcpy/scrcpy.exe" ] \
        || warn "cache/scrcpy/scrcpy.exe 不存在 —— 首次投屏会走云端下载"
else
    warn "无 assets，跳过随包工具"
fi

# ── [4] strip ────────────────────────────────────────────────────────────────
# Rust 的 Cargo.toml 已设 strip="symbols"，release 产物本来就没有调试符号。
# 这里仍跑一遍 strip：① 兜底（改配置时不会静默变胖）② 统计真实体积。
if [ "$STRIP" = "1" ]; then
    log "[4/8] strip 调试符号"
    for exe in "$BIN_DIR"/*.exe; do
        before=$(stat -c%s "$exe")
        "$MINGW_BIN/strip.exe" "$exe" 2>/dev/null || true
        after=$(stat -c%s "$exe")
        printf '  %-22s %10d → %10d 字节\n' "$(basename "$exe")" "$before" "$after"
    done
else
    log "[4/8] 跳过 strip（--no-strip）"
fi

# ── [5] UPX 压缩 ─────────────────────────────────────────────────────────────
PACK_INFO="未压缩"
if [ "$UPX" = "0" ]; then
    log "[5/8] 跳过 UPX（--no-upx）"
    PACK_INFO="跳过（--no-upx）"
elif [ ! -x "$UPX_BIN" ]; then
    warn "跳过 UPX：未找到 upx（pacman -S mingw-w64-x86_64-upx 可装）"
    PACK_INFO="未压缩（缺 UPX）"
else
    log "[5/8] UPX --best --lzma 压缩 exe"
    # 🔴 只压 exe。assets/ 与 cache/ 里的东西一律不压：
    #    adb/scrcpy 是外部程序，压了要么起不来，要么被杀软重点关照；
    #    资源 zip 本来就压过，再压是负收益。
    PKG_BEFORE=$(du -sk "$PKG_DIR" | cut -f1)
    UPX_TARGETS=()
    for exe in "$BIN_DIR"/*.exe; do UPX_TARGETS+=("$exe"); done
    "$UPX_BIN" --best --lzma --quiet "${UPX_TARGETS[@]}" || fail "UPX 压缩失败"
    PKG_AFTER=$(du -sk "$PKG_DIR" | cut -f1)
    for exe in "$BIN_DIR"/*.exe; do
        printf '  %-22s %10d 字节\n' "$(basename "$exe")" "$(stat -c%s "$exe")"
    done
    log "整包：$(( PKG_BEFORE / 1024 ))MB → $(( PKG_AFTER / 1024 ))MB（$(( PKG_AFTER * 100 / PKG_BEFORE ))%）"
    PACK_INFO="UPX --best --lzma（$(( PKG_BEFORE / 1024 ))MB → $(( PKG_AFTER / 1024 ))MB）"
fi

# ── [6] 依赖闭包闸门 ─────────────────────────────────────────────────────────
# 判据必须是「包内有没有这个文件」，不是「本机能不能找到」—— 后者在开发机上恒真，
# 正是漏检来源（C++ 版就栽在 liblzma-5.dll 上）。
log "[6/8] 依赖闭包闸门"
DEP_CHECK="$ROOT_DIR/tools/check-package-deps.py"
PYTHON_BIN=""
for cand in "$MSYS_ROOT/mingw64/bin/python.exe" "$MSYS_ROOT/usr/bin/python3.exe" python python3; do
    if command -v "$cand" >/dev/null 2>&1; then PYTHON_BIN="$cand"; break; fi
done
if [ -f "$DEP_CHECK" ] && [ -n "$PYTHON_BIN" ]; then
    "$PYTHON_BIN" "$DEP_CHECK" "$BIN_DIR" \
        || fail "bin/ 依赖闭包不完整（上面列了缺哪个）—— 装到用户机器上会起不来"
else
    warn "找不到 check-package-deps.py 或 python，跳过闸门"
fi

# ── [7] 脱环境实测 ───────────────────────────────────────────────────────────
# 关键：把 mingw64 和 cargo 从 PATH 里剔掉再跑。
# 开发机上永远能过（PATH 里有 mingw64），只有剔掉才是用户机器视角。
#
# 🔴 不能把 PATH 清到只剩 /usr/bin：Windows 进程启动依赖 System32（CreateProcess、
#    kernel32 等），缺了它 `env ./xxx.exe` 会直接报 "Permission denied"——
#    看起来像文件没执行权限，其实是子进程起不来（2026-12-06 实测踩到）。
#    所以只剔开发工具链，保留 Windows 系统目录。
log "[7/8] 脱环境实测（PATH 剔除 mingw64 / cargo）"
CLN_PATH=$(echo "$PATH" | tr ':' '\n' \
    | grep -v 'msys64/mingw64/bin' | grep -v '\.cargo/bin' | grep -v '^/mingw64/bin$' \
    | paste -sd: -)
# 兜底：确保 System32 一定在（原 PATH 里没有时补上）。
case ":$CLN_PATH:" in
    *':/c/Windows/System32:'*) ;;
    *) CLN_PATH="/c/Windows/System32:/c/Windows:$CLN_PATH" ;;
esac

# ① CLI 必须能在纯净环境里输出 NDJSON
# 用 (cd … && env … ./exe) 时，MSYS 下 env 会拒绝执行相对路径的 exe
# （实测报 "Permission denied"，但同一文件直接执行正常）。
# 统一改绝对路径，避免依赖 MSYS 对相对可执行路径的处理差异。
CLI_OUT=$( env PATH="$CLN_PATH" "$BIN_DIR/kunclient-cli.exe" --version 2>&1 )
echo "$CLI_OUT" | grep -q '"version"' \
    || { echo "--- 输出 ---" >&2; echo "$CLI_OUT" >&2; fail "实测失败：kunclient-cli.exe 无法在纯净环境运行"; }
log "  kunclient-cli.exe ✓"

# ② busybox：kun-ui.exe 带参数必须等同 CLI
BUSYBOX_OUT=$( env PATH="$CLN_PATH" "$BIN_DIR/kun-ui.exe" --version 2>&1 )
echo "$BUSYBOX_OUT" | grep -q '"version"' \
    || fail "实测失败：kun-ui.exe 的 busybox CLI 模式失效（带参数应执行 CLI）"
log "  kun-ui.exe busybox 模式 ✓"

# ③ 对包内缓存做体检，并在隔离状态目录启动界面。
CLI_CHECK=$( env PATH="$CLN_PATH" KUN_STATE_ROOT="$PKG_DIR" "$BIN_DIR/kunclient-cli.exe" tools check 2>&1 ) \
    || fail "随包 ADB、Fastboot 或 scrcpy 资源不可用：$CLI_CHECK"
log "  随包工具体检 ✓"

SMOKE_STATE="$(mktemp -d "$DIST_ROOT/.smoke.XXXXXXXX")" || fail "无法创建冒烟目录"
(
    cd "$BIN_DIR" || exit 1
    env PATH="$CLN_PATH" KUN_STATE_ROOT="$SMOKE_STATE" "$BIN_DIR/kun-ui.exe" >/dev/null 2>&1 &
    ui_pid=$!
    trap 'kill "$ui_pid" 2>/dev/null || true; wait "$ui_pid" 2>/dev/null || true' EXIT
    sleep 8
    kill -0 "$ui_pid" 2>/dev/null
) || fail "实测失败：kun-ui.exe 在纯净环境下启动即退出（部署可能缺 DLL 或 UPX 后异常）"
log "  kun-ui.exe 启动 8 秒未崩溃 ✓"

# ── [8] 版本说明 + 打 zip + 校验 ─────────────────────────────────────────────
# 版本说明必须在打包**之前**写进 PKG_DIR，否则不会被 zip 进去。
log "[8/8] 生成版本说明 + 打包 zip"
MD5_EXE=$(md5sum "$BIN_DIR/kun-ui.exe" | awk '{print $1}')
cat > "$PKG_DIR/版本说明.txt" <<EOF
KunClient Rust ${VERSION} · ${CHANNEL} 渠道 · ${DATE} 构建
================================================================

本包为 Rust 重写版（kun-ui / kunclient-cli / kun-server / kun-website）。
运行入口：bin\\kun-ui.exe
  · kun-ui.exe 是 busybox：无参数启动界面，带参数等同 CLI。
  · bin\\kunclient-cli.exe 单独保留一份，供外部脚本按文件名调用。
  · 两个 exe 必须同目录（UI 的 EDL 动作会调 CLI 并解析其 NDJSON 事件）。

----------------------------------------------------------------
随包工具
----------------------------------------------------------------

cache\\ 下是 platform-tools（adb/fastboot）与 scrcpy。
安装器需把 cache\\ 下的内容铺到：
  %LOCALAPPDATA%\\KunClientState\\cache\\

这是 Rust 版 ToolsPaths::detect() 的查找口径，与 C++ 版读 exe 同级
platform-tools\\ 不同。不铺也能用，但首次点 ADB / 投屏会走云端下载。

----------------------------------------------------------------
开源许可与源码
----------------------------------------------------------------

本程序以 GNU General Public License v3.0 发布（GPL-3.0-only）。
完整许可证见随包 LICENSE 与 THIRD_PARTY-NOTICES-GPL-3.0.txt。

GPLv3 §6：分发二进制时须提供源码获取方式。本版本源码地址：

  ${SOURCE_URL}
  ${SOURCE_URL_2}   （镜像）

第三方组件（Qt / OpenSSL / FFmpeg / platform-tools / scrcpy 等）
的许可证与版权声明见随包 THIRD_PARTY-NOTICES*.txt。

使用前请完整阅读随包 DISCLAIMER.md（免责声明）。

----------------------------------------------------------------
构建信息
----------------------------------------------------------------

  压缩方式：${PACK_INFO}
  MD5      ：kun-ui.exe  ${MD5_EXE}
  文件数   ：$(find "$PKG_DIR" -type f | wc -l)

  bin/ 清单：
$(for exe in "$BIN_DIR"/*.exe; do printf '    %-22s %d 字节\n' "$(basename "$exe")" "$(stat -c%s "$exe")"; done)

----------------------------------------------------------------
构建命令
----------------------------------------------------------------

  cd src/rust2
  ./build-release.sh              # 全量：构建 + 组包 + strip + UPX + 校验 + zip
  ./build-release.sh --no-upx     # 不压缩（排查崩溃用，栈回溯才是真实地址）
  ./build-release.sh --no-build   # 跳过 cargo build，用现有 target/release
  KUN_CHANNEL=beta ./build-release.sh   # 换渠道名

注意：MSYS2 的 mingw64 必须在 PATH 最前面（脚本已内置，手动构建时需自己设）。
  windres 预处理阶段要 popen gcc，只给 windres 绝对路径不够；
  缺了会报 failed to add native library ...kernel32.dll_imports.lib。
EOF

rm -f "$ZIP_PATH"
# MSYS 里不一定装了 zip（pacman -S zip）。没有就退回 PowerShell 的 Compress-Archive，
# 再不行用 python zipfile —— 三者都不可用才算失败。
ZIP_OK=0
if command -v zip >/dev/null 2>&1; then
    ( cd "$DIST_ROOT" && zip -qr "$(basename "$ZIP_PATH")" "$PKG_NAME" ) && ZIP_OK=1
fi
if [ "$ZIP_OK" != "1" ] && command -v powershell.exe >/dev/null 2>&1; then
    WIN_ZIP="$(echo "$ZIP_PATH" | sed -E 's#^/([A-Za-z])/#\1:/#')"
    WIN_PKG="$(echo "$PKG_DIR" | sed -E 's#^/([A-Za-z])/#\1:/#')"
    powershell.exe -NoProfile -Command \
        "Compress-Archive -Path '$(echo "$WIN_PKG" | sed 's#/#\\#g')' -DestinationPath '$(echo "$WIN_ZIP" | sed 's#/#\\#g')' -CompressionLevel Optimal -Force" \
        >/dev/null 2>&1 && ZIP_OK=1
fi
if [ "$ZIP_OK" != "1" ] && [ -n "${PYTHON_BIN:-}" ]; then
    "$PYTHON_BIN" - "$PKG_DIR" "$ZIP_PATH" <<'PY' && ZIP_OK=1
import os, sys, zipfile
src, dst = sys.argv[1], sys.argv[2]
with zipfile.ZipFile(dst, "w", zipfile.ZIP_DEFLATED, compresslevel=6) as z:
    for root, _, files in os.walk(src):
        for f in files:
            full = os.path.join(root, f)
            z.write(full, os.path.relpath(full, os.path.dirname(src)))
PY
fi
[ "$ZIP_OK" = "1" ] || fail "zip 打包失败（zip / powershell / python 都不可用）"

MD5_ZIP=$(md5sum "$ZIP_PATH" | awk '{print $1}')
SHA_ZIP=$(sha256sum "$ZIP_PATH" | awk '{print $1}')

# SHA256 旁挂文件：与 dist 里既有产物同格式（<hash>  <文件名>），
# 供下载页/更新链路直接读。
SHA_FILE="$DIST_ROOT/$PKG_NAME-SHA256.txt"
echo "$SHA_ZIP  $(basename "$ZIP_PATH")" > "$SHA_FILE"

# 打包后把 zip 的 md5/sha 补记进包内说明（包已打好，所以只更新解压目录里那份，
# 供用户直接查看；zip 内那份不含自身校验值，这是循环依赖，无法避免）。
{
    echo ""
    echo "----------------------------------------------------------------"
    echo "校验值（zip 自身）"
    echo "----------------------------------------------------------------"
    echo ""
    echo "  MD5   ：$MD5_ZIP"
    echo "  SHA256：$SHA_ZIP"
    echo "  文件  ：$(basename "$ZIP_PATH")"
} >> "$PKG_DIR/版本说明.txt"

echo ""
echo "============================================================"
echo "  构建完成"
echo "============================================================"
echo "  版本  : $VERSION"
echo "  目录  : ${PKG_DIR#$ROOT_DIR/}"
echo "  压缩包: ${ZIP_PATH#$ROOT_DIR/}"
echo "  体积  : $(du -sh "$PKG_DIR" | cut -f1)（zip $(du -h "$ZIP_PATH" | cut -f1)）"
echo "  压缩  : $PACK_INFO"
echo "  MD5   : kun-ui.exe  $MD5_EXE"
echo "          zip         $MD5_ZIP"
echo "  文件  : $(find "$PKG_DIR" -type f | wc -l) 个"
echo "============================================================"
echo ""
log "bin/ 内容："
find "$BIN_DIR" -maxdepth 1 -type f -printf '  %f  (%s 字节)\n' | sort
if [ -d "$CACHE_DIR" ]; then
    log "cache/（安装器需铺到 %LOCALAPPDATA%\\KunClientState\\cache）："
    find "$CACHE_DIR" -maxdepth 1 -mindepth 1 -type d -printf '  %f/\n' | sort
fi

echo "=== BUILD_RELEASE_DONE ==="
