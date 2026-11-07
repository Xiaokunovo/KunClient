#!/usr/bin/env bash
# ─────────────────────────────────────────────────────────────────────────────
#  把当前版本的客户端推到 Gitee「国内镜像」分支（mirror）
#
#  为什么需要：Cloudflare 在国内的线路经常只有 0.3~0.5 MB/s（实测本机到 CF
#  被路由到阿姆斯特丹），而 Gitee 国内直连能到 2~3 MB/s。官网下载卡的主按钮
#  已指向 Gitee 镜像；自动更新仍走 Cloudflare（8 MB 可接受，且签名链不变）。
#
#  产物（分支 mirror 根目录，全部免登录可下）：
#    KunClient-<ver>.exe          主程序（<10 MB，Gitee 匿名直链可直接下）
#    KunClient-<ver>.7z.001..00N  完整包分卷（>10 MB 匿名下载会被 Gitee 拦，
#                                 单卷必须 <10 MB；7-Zip 打开 .001 解压）
#    README.txt                   下载与校验说明
#
#  用法：
#    tools/publish-gitee-mirror.sh
#      （默认读 src/cpp/dist-static/KunClient-<ver>-upx.exe 和 KunClient-<ver>.7z）
#    MIRROR_PARTS=6 tools/publish-gitee-mirror.sh   # 分卷数（默认 6）
#    MIRROR_DRY_RUN=1 tools/publish-gitee-mirror.sh # 只准备目录，不 push
#
#  前置：~/.ssh/gitee_ed25519 已配好、有 gitee 仓库写权限。
# ─────────────────────────────────────────────────────────────────────────────
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIST="$ROOT/src/cpp/dist-static"
VER=$(grep -oP 'kVersionString = "\K[0-9.]+' "$ROOT/src/cpp/kc/version.h" | head -1)
[ -n "$VER" ] || { echo "读不到 kVersionString" >&2; exit 1; }

EXE="$DIST/KunClient-${VER}-upx.exe"
ZIP="$DIST/KunClient-${VER}.7z"
[ -f "$EXE" ] || { echo "找不到 $EXE（先跑 build-static.sh --min-qt --7z，再打成含 y700root 的完整 7z）" >&2; exit 1; }
[ -f "$ZIP" ] || { echo "找不到 $ZIP" >&2; exit 1; }

PARTS="${MIRROR_PARTS:-6}"
WORK="$ROOT/tmp/gitee-mirror-publish"
rm -rf "$WORK"
mkdir -p "$WORK"
cd "$WORK"

git init -q
# MSYS2 的 git 不一定继承 Windows 侧全局身份，这里兜一个本地身份（只影响镜像提交）
git config user.name >/dev/null 2>&1 || git config user.name "KunClient Release"
git config user.email >/dev/null 2>&1 || git config user.email "release@kunclient.local"
git checkout -q --orphan mirror
cp "$EXE" "KunClient-${VER}.exe"

python_bin=""
for c in /e/msys64/mingw64/bin/python.exe python python3; do
    command -v "$c" >/dev/null 2>&1 && python_bin="$c" && break
done
[ -n "$python_bin" ] || { echo "找不到 python" >&2; exit 1; }

"$python_bin" - "$ZIP" "$PARTS" "$VER" <<'PY'
import hashlib, os, sys
zip_path, parts, ver = sys.argv[1], int(sys.argv[2]), sys.argv[3]
data = open(zip_path, 'rb').read()
chunk = (len(data) + parts - 1) // parts
if chunk >= 10 * 1024 * 1024:
    sys.exit(f"分卷 {chunk} B 仍 >=10 MB，Gitee 匿名会 403，请增大 MIRROR_PARTS")
names = []
for i in range(parts):
    name = f"KunClient-{ver}.7z.{i+1:03d}"
    seg = data[i*chunk:(i+1)*chunk]
    open(name, 'wb').write(seg)
    names.append((name, len(seg), hashlib.sha256(seg).hexdigest()))
def sha(p):
    return hashlib.sha256(open(p, 'rb').read()).hexdigest()
lines = [f'KunClient {ver} 国内镜像（Gitee，免登录）', '',
         '一、主程序（刷机/工具功能完整）',
         f'  KunClient-{ver}.exe  {os.path.getsize(f"KunClient-{ver}.exe")} B',
         f'  SHA-256: {sha(f"KunClient-{ver}.exe")}',
         '  直接双击运行即可（Y700 Root / 固件下载需要下面的完整包资源）。', '',
         '二、完整包（主程序 + y700root 资源）',
         f'  Gitee 未登录单文件上限约 10 MB，因此拆成 {parts} 个分卷。',
         '  把全部文件下载到同一个文件夹，然后用 7-Zip 打开 .001 解压。',
         f'  合并后 SHA-256: {hashlib.sha256(data).hexdigest()}', '  分卷 SHA-256：']
lines += [f'    {n}  {h}' for n, _, h in names]
lines += ['', '三、校验和（与官网 https://kunawa.cn 一致）',
          f'  主程序 SHA-256: {sha(f"KunClient-{ver}.exe")}',
          f'  7z     SHA-256: {hashlib.sha256(data).hexdigest()}', '',
          '官网：https://kunawa.cn']
open('README.txt', 'w', encoding='utf-8').write('\n'.join(lines) + '\n')
print(f'准备完成：{len(names)} 个分卷，单卷 {chunk} B')
PY

git add -A
git commit -q -m "mirror: KunClient ${VER}"
git remote add gitee git@gitee.com:Xiaokunovoawa/kun-client.git

if [ "${MIRROR_DRY_RUN:-0}" = "1" ]; then
    echo "MIRROR_DRY_RUN=1：目录已备好（$WORK），未 push"
    exit 0
fi

# 用环境里的 ssh（Git 自带）。不要改成 Windows OpenSSH + Windows 路径：
# 这套 shell 会对 GIT_SSH_COMMAND 里的 C:/… 做路径转换，变成 `C;…` 直接执行失败。
GIT_SSH_COMMAND="ssh -i $HOME/.ssh/gitee_ed25519 -o StrictHostKeyChecking=no" \
    git push -f gitee mirror
echo "Gitee 镜像已更新：https://gitee.com/Xiaokunovoawa/kun-client/tree/mirror"
