// 生成 VMProtect 保护版 KunClient 包（单文件 exe + 完整 zip + exe-only zip）。
// 前提：合法 VMProtect + tools/vmp/VMProtect_Con.exe + tools/vmp/KunClient.vmp。
// 缺任一项直接报错退出，绝不静默产出未保护包。
import fs from 'node:fs';
import path from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';

const root = 'E:/flashtool/src/rust2';
const vmpDir = path.join(root, 'tools', 'vmp');
const vmpBin = process.env.VMP_BIN || path.join(vmpDir, 'VMProtect_Con.exe');
const vmpProj = process.env.VMP_PROJECT || path.join(vmpDir, 'KunClient.vmp');
const inputDir = path.join(root, 'target', 'vmp-input');
const outputDir = path.join(root, 'target', 'vmp-output');
const relDir = path.join(root, 'dist', 'KunClient-Rust-1.0.0-beta-20261121');
const names = ['kun-ui.exe', 'kunclient-cli.exe', 'kun-server.exe', 'kun-website.exe'];
const stage = 'C:/Users/Administrator/AppData/Local/Temp/kun-vmp-stage';

function die(msg) { console.error('[VMP 错误] ' + msg); process.exit(1); }

// ── 1. 前置校验（fail closed）──────────────────────────────────────────────
if (!fs.existsSync(vmpBin)) die('未找到 VMProtect_Con.exe：' + vmpBin + '\n请安装合法 VMProtect 并设置 VMP_BIN。');
if (!fs.existsSync(vmpProj)) die('未找到 VMP 工程：' + vmpProj + '\n请先用 VMProtect GUI 生成 KunClient.vmp（见 tools/vmp/README.md）。');

// ── 2. 准备固定输入目录（与 .vmp 工程里的 Input file 一致）────────────────
fs.rmSync(inputDir, { recursive: true, force: true });
fs.mkdirSync(inputDir, { recursive: true });
for (const n of names) fs.copyFileSync(path.join(root, 'target/release', n), path.join(inputDir, n));
fs.rmSync(outputDir, { recursive: true, force: true });
fs.mkdirSync(outputDir, { recursive: true });
console.log('[1] release 产物已复制到 ' + inputDir);

// ── 3. 调用 VMProtect 加壳 ────────────────────────────────────────────────
const sh = 'C:/Program Files/Git/bin/bash.exe';
const r = spawnSync(sh, ['-lc', `cd /e/flashtool/src/rust2 && ./tools/vmp/protect-vmp.sh`], {
  env: { ...process.env, VMP_BIN: vmpBin, VMP_PROJECT: vmpProj },
  stdio: 'inherit',
});
if (r.status !== 0) die('protect-vmp.sh 失败，构建中止。');
const protectedExe = path.join(outputDir, 'kun-ui.exe');
if (!fs.existsSync(protectedExe)) die('未生成受保护产物：' + protectedExe);

// ── 4. 用受保护 exe 组装 dist 与打包暂存 ──────────────────────────────────
fs.copyFileSync(protectedExe, path.join(relDir, 'bin', 'kun-ui.exe'));
fs.rmSync(stage, { recursive: true, force: true });
fs.mkdirSync(stage, { recursive: true });
for (const n of names) {
  const src = n === 'kun-ui.exe' ? protectedExe : path.join(root, 'target/release', n);
  fs.copyFileSync(src, path.join(relDir, 'bin', n));
  fs.copyFileSync(src, path.join(stage, n));
}
fs.copyFileSync(path.join(relDir, 'VERSION.md'), path.join(stage, 'VERSION.md'));
const runVbs = 'Set sh = CreateObject("WScript.Shell")\r\nsh.Run """kun-ui.exe""", 1, False\r\n';
fs.writeFileSync(path.join(stage, 'run.vbs'), runVbs, 'ascii');
console.log('[2] 受保护 kun-ui.exe 已进入打包暂存');

// ── 5. IExpress 静默自解压 ────────────────────────────────────────────────
const out = path.join(root, 'dist', 'KunClient-1.0.0-beta-VMP.exe');
const sed = `; KunClient VMP-protected single-file launcher
[Version]
Class=IEXPRESS
SEDVersion=3
[Options]
PackagePurpose=InstallApp
ShowInstallProgramWindow=0
HideExtractAnimation=1
UseLongFileName=1
InsideCompressed=0
CAB_FixedSize=0
CAB_ResvCodeSigning=0
RebootMode=N
InstallPrompt=%InstallPrompt%
DisplayLicense=%DisplayLicense%
FinishMessage=%FinishMessage%
TargetName=%TargetName%
FriendlyName=%FriendlyName%
AppLaunched=%AppLaunched%
PostInstallCmd=%PostInstallCmd%
AdminQuietInstCmd=%AdminQuietInstCmd%
UserQuietInstCmd=%UserQuietInstCmd%
SourceFiles=SourceFiles
[Strings]
InstallPrompt=
DisplayLicense=
FinishMessage=
TargetName=${out.replace(/\//g, '\\\\')}
FriendlyName=KunClient 1.0.0 beta (VMProtect)
AppLaunched=wscript.exe //B //Nologo run.vbs
PostInstallCmd=<None>
AdminQuietInstCmd=
UserQuietInstCmd=
FILE0="kun-ui.exe"
FILE1="kunclient-cli.exe"
FILE2="kun-server.exe"
FILE3="kun-website.exe"
FILE4="VERSION.md"
FILE5="run.vbs"
[SourceFiles]
SourceFiles0=${stage.replace(/\//g, '\\\\')}
[SourceFiles0]
%FILE0%=
%FILE1%=
%FILE2%=
%FILE3%=
%FILE4%=
%FILE5%=
`;
const sedPath = 'C:/Users/Administrator/AppData/Local/Temp/kun-vmp.sed';
fs.writeFileSync(sedPath, sed, 'utf8');
fs.rmSync(out, { force: true });
execFileSync('cmd', ['/c', 'iexpress', '/N', sedPath.replace(/\//g, '\\')], { stdio: 'inherit' });
if (!fs.existsSync(out)) die('IExpress 未生成 ' + out);
console.log('[3] 单文件已生成：' + out);
console.log('=== VMP 保护版打包完成 ===');
