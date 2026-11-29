#!/usr/bin/env bash
# ─────────────────────────────────────────────────────────────────────────────
#  protect-vmp.sh — 用 VMProtect 保护 Rust 产物（kun-ui.exe 等）
#
#  前置（需用户自备，本仓库不提供破解/授权绕过）：
#    1) 安装【合法授权】的 VMProtect（含 VMProtect_Con.exe 控制台）。
#    2) 用 VMProtect GUI 打开固定路径的待保护 exe，配置：
#         Options → Mode       = Virtualization（或 Mutation + Virtualization）
#         Miscellaneous        = Compress output file（+ Watermark 可选）
#         Settings             = 填入合法 License
#         Input file           = <repo>/src/rust2/target/vmp-input/kun-ui.exe
#         Output file          = <repo>/src/rust2/target/vmp-output/kun-ui.exe
#       保存工程为 tools/vmp/KunClient.vmp
#    3) 把 VMProtect_Con.exe 放到 tools/vmp/，或设 VMP_BIN 指向它。
#
#  行为：
#    · VMP_BIN 或 .vmp 工程任一缺失 → 明确报错退出（不静默发未保护包）。
#    · VMProtect 非零退出 → 中止。
#    · 成功后把受保护产物交给调用方（package-with-vmp.mjs）打包。
#
#  用法（通常由 package-with-vmp.mjs 调用）：
#    ./tools/vmp/protect-vmp.sh
# ─────────────────────────────────────────────────────────────────────────────
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
VMP_BIN="${VMP_BIN:-$SCRIPT_DIR/VMProtect_Con.exe}"
VMP_PROJECT="${VMP_PROJECT:-$SCRIPT_DIR/KunClient.vmp}"
INPUT_DIR="$ROOT/target/vmp-input"
OUTPUT_DIR="$ROOT/target/vmp-output"

log()  { printf '\033[36m[%s]\033[0m %s\n' "$(date +%H:%M:%S)" "$*" >&2; }
fail() { printf '\033[31m[VMP 错误]\033[0m %s\n' "$*" >&2; exit 1; }

[ -f "$INPUT_DIR/kun-ui.exe" ] || fail "找不到待保护文件：$INPUT_DIR/kun-ui.exe（先运行 package-with-vmp.mjs）"
[ -x "$VMP_BIN" ] || fail "未找到 VMProtect_Con.exe（$VMP_BIN）。请安装合法 VMProtect 并设置 VMP_BIN。"
[ -f "$VMP_PROJECT" ] || fail "未找到 VMP 工程（$VMP_PROJECT）。请先用 VMProtect GUI 生成 KunClient.vmp。"

mkdir -p "$OUTPUT_DIR"
rm -f "$OUTPUT_DIR/kun-ui.exe"

log "VMProtect 加壳 + 虚拟化 + 压缩：kun-ui.exe"
"$VMP_BIN" "$VMP_PROJECT"
RC=$?
[ "$RC" -eq 0 ] || fail "VMProtect_Con 返回 $RC，加壳失败。"

[ -f "$OUTPUT_DIR/kun-ui.exe" ] || fail "未生成受保护产物：$OUTPUT_DIR/kun-ui.exe（请检查 .vmp 的 Output file 设置）"

SIZE=$(stat -c%s "$OUTPUT_DIR/kun-ui.exe" 2>/dev/null || echo "?")
log "加壳完成：$OUTPUT_DIR/kun-ui.exe（$SIZE bytes）"
exit 0
