// 免费壳方案：strip（去符号）+ UPX 5.2.1（压缩壳），产出 KunClient-1.0.0-beta-UPX.exe
// 说明：UPX 是免费压缩壳，不提供 VMProtect 级虚拟化/加密；详见 tools/free-pack/README.md。
import fs from 'node:fs';
import path from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';

const root = 'E:/flashtool/src/rust2';
const dist = path.join(root, 'dist');
// 默认沿用历史产物名；设置 KC_BUILD_DATE / KC_VERSION 可出带日期的新版本包。
const version = process.env.KC_VERSION || '1.0.0-beta';
const buildDate = process.env.KC_BUILD_DATE || '20261121';
const tag = process.env.KC_BUILD_DATE ? `${version}-${buildDate}` : version;
const relDir = path.join(dist, `KunClient-Rust-${version}-${buildDate}`);
const upx = process.env.UPX_BIN || 'E:/msys64/ucrt64/bin/upx.exe';
const names = ['kun-ui.exe', 'kunclient-cli.exe', 'kun-server.exe', 'kun-website.exe'];
// Y700 一键免解 Root 的无界面引擎与资源（C++ 完整 RootWorker）
const rootCliSrc = 'E:/flashtool/src/cpp/build/kun-root-cli.exe';
const y700ResSrc = 'E:/flashtool/src/cpp/resources/y700root';
// C++ Root 引擎的运行库（Slint 的 Rust 产物不需要这些，只有 kun-root-cli.exe 用）
const mingwBin = 'E:/msys64/mingw64/bin';
const rootRuntimeDlls = [
  'Qt6Core.dll', 'Qt6SerialPort.dll',
  'libgcc_s_seh-1.dll', 'libstdc++-6.dll', 'libwinpthread-1.dll',
  'zlib1.dll', 'libzstd.dll', 'libb2-1.dll', 'libdouble-conversion.dll',
  'libicuin78.dll', 'libicuuc78.dll', 'libicudt78.dll', 'libpcre2-16-0.dll',
];
const stage = 'C:/Users/Administrator/AppData/Local/Temp/kun-upx-stage';
const packed = 'C:/Users/Administrator/AppData/Local/Temp/kun-upx-packed';

function die(msg) { console.error('[UPX 错误] ' + msg); process.exit(1); }
if (!fs.existsSync(upx)) die('未找到 upx.exe：' + upx);

// ── 1. 复制 release 产物并 UPX 加壳 ──────────────────────────────────────
fs.rmSync(packed, { recursive: true, force: true });
fs.mkdirSync(packed, { recursive: true });
const allExeNames = [...names, 'kun-root-cli.exe'];
for (const n of allExeNames) {
  const src = n === 'kun-root-cli.exe' ? rootCliSrc : path.join(root, 'target/release', n);
  if (!fs.existsSync(src)) die('未找到待打包文件：' + src);
  const dst = path.join(packed, n);
  fs.copyFileSync(src, dst);
  const before = fs.statSync(dst).size;
  // KC_SKIP_UPX=1：某些机器上的杀软会删掉刚加壳的 exe，测试版可以跳过 UPX 直接打包。
  if (process.env.KC_SKIP_UPX !== '1') {
    const r = spawnSync(upx, ['--best', '--compress-icons=0', dst], { stdio: 'pipe', encoding: 'utf8' });
    if (r.status !== 0) die(`${n} 加壳失败：${r.stderr || r.stdout}`);
  }
  const after = fs.statSync(dst).size;
  console.log(`[UPX] ${n}: ${(before / 1048576).toFixed(2)} MB -> ${(after / 1048576).toFixed(2)} MB`);
}

// Root 引擎的 Qt/MinGW 运行库（不压缩，避免 DLL 加壳兼容问题）
for (const dll of rootRuntimeDlls) {
  const src = path.join(mingwBin, dll);
  if (!fs.existsSync(src)) die('未找到 Root 引擎运行库：' + src);
  fs.copyFileSync(src, path.join(packed, dll));
}

// ── 2. 用加壳产物组装 dist 与暂存 ────────────────────────────────────────
// UPX 在 Windows 上偶尔会延迟把临时文件改名成目标名（杀软扫描），等一下再复制。
await new Promise(r => setTimeout(r, 1200));
for (const n of allExeNames) {
  const src = path.join(packed, n);
  for (let attempt = 0; attempt < 10 && !fs.existsSync(src); attempt++) {
    await new Promise(r => setTimeout(r, 500));
  }
  if (!fs.existsSync(src)) die(`加壳产物未就绪：${src}`);
  fs.copyFileSync(src, path.join(relDir, 'bin', n));
}
for (const dll of rootRuntimeDlls) fs.copyFileSync(path.join(packed, dll), path.join(relDir, 'bin', dll));
if (!fs.existsSync(y700ResSrc)) die('未找到 Y700 Root 资源：' + y700ResSrc);
fs.rmSync(path.join(relDir, 'bin', 'y700root'), { recursive: true, force: true });
fs.cpSync(y700ResSrc, path.join(relDir, 'bin', 'y700root'), { recursive: true });
fs.rmSync(stage, { recursive: true, force: true });
fs.mkdirSync(stage, { recursive: true });
for (const n of allExeNames) fs.copyFileSync(path.join(packed, n), path.join(stage, n));
for (const dll of rootRuntimeDlls) fs.copyFileSync(path.join(packed, dll), path.join(stage, dll));
fs.cpSync(path.join(relDir, 'bin', 'y700root'), path.join(stage, 'y700root'), { recursive: true });
fs.copyFileSync(path.join(relDir, 'VERSION.md'), path.join(stage, 'VERSION.md'));
// IExpress 会在启动脚本退出后清理临时目录，因此 Root 引擎必须展开到持久目录。
// 展开后用进程环境变量告诉 Rust UI 去哪里找 CLI 与资源（见 y700_root_paths）。
const runVbs = [
  'Set sh = CreateObject("WScript.Shell")',
  'Set fso = CreateObject("Scripting.FileSystemObject")',
  'If fso.FileExists("payload.zip") Then',
  '  target = sh.ExpandEnvironmentStrings("%LOCALAPPDATA%\\KunClientState\\root-runtime")',
  `  sh.Run "powershell.exe -NoProfile -Command ""Expand-Archive -Path 'payload.zip' -DestinationPath '" & target & "' -Force""", 0, True`,
  '  Set env = sh.Environment("PROCESS")',
  '  env("KC_ROOT_CLI") = target & "\\kun-root-cli.exe"',
  '  env("KC_ROOT_RESOURCES") = target & "\\y700root"',
  'End If',
  'sh.Run """kun-ui.exe""", 1, False',
  '',
].join('\r\n');
fs.writeFileSync(path.join(stage, 'run.vbs'), runVbs, 'ascii');

// ── 3. IExpress 单文件 ────────────────────────────────────────────────────
// IExpress 清单只放一个 payload.zip：Root 引擎、Qt 运行库、55 个资源全部塞进去，
// 由 run.vbs 在自解压临时目录展开到当前目录，避免多文件/子目录清单的不稳定。
const payloadDir = path.join(stage, 'payload');
fs.rmSync(payloadDir, { recursive: true, force: true });
fs.mkdirSync(payloadDir, { recursive: true });
fs.cpSync(path.join(relDir, 'bin', 'y700root'), path.join(payloadDir, 'y700root'), { recursive: true });
for (const dll of rootRuntimeDlls) fs.copyFileSync(path.join(packed, dll), path.join(payloadDir, dll));
fs.copyFileSync(path.join(packed, 'kun-root-cli.exe'), path.join(payloadDir, 'kun-root-cli.exe'));
const resZip = path.join(stage, 'payload.zip');
fs.rmSync(resZip, { force: true });
execFileSync('powershell.exe', ['-NoProfile', '-Command',
  `Compress-Archive -Path '${path.join(payloadDir, '*')}' -DestinationPath '${resZip}' -CompressionLevel Optimal`],
  { stdio: 'pipe' });
const extraFiles = ['payload.zip'];
const fileStrings = extraFiles.map((f, i) => `FILE${6 + i}="${f}"`).join('\n');
const sourceEntries = extraFiles.map((_, i) => `%FILE${6 + i}%=`).join('\n');
const out = path.join(dist, `KunClient-${tag}-UPX.exe`);
const sed = `; KunClient UPX-packed single-file launcher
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
FriendlyName=KunClient ${version.replace('-beta', ' beta')} (${buildDate}, UPX)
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
${fileStrings}
[SourceFiles]
SourceFiles0=${stage.replace(/\//g, '\\\\')}
[SourceFiles0]
%FILE0%=
%FILE1%=
%FILE2%=
%FILE3%=
%FILE4%=
%FILE5%=
${sourceEntries}
`;
const sedPath = 'C:/Users/Administrator/AppData/Local/Temp/kun-upx.sed';
fs.writeFileSync(sedPath, sed, 'utf8');
fs.rmSync(out, { force: true });
execFileSync('cmd', ['/c', 'iexpress', '/N', sedPath.replace(/\//g, '\\')], { stdio: 'inherit' });
if (!fs.existsSync(out)) die('IExpress 未生成 ' + out);

// ── 4. zip ────────────────────────────────────────────────────────────────
// IExpress 已收进 y700root.zip；单独 exe 包不再重复收已展开的资源目录。
fs.rmSync(path.join(stage, 'y700root'), { recursive: true, force: true });
fs.rmSync(path.join(stage, 'payload'), { recursive: true, force: true });
const zipFull = path.join(dist, `KunClient-Rust-${version}-${buildDate}-UPX.zip`);
const zipExe = path.join(dist, `KunClient-${tag}-exe-only-UPX.zip`);
for (const z of [zipFull, zipExe]) fs.rmSync(z, { force: true });
execFileSync('powershell.exe', ['-NoProfile', '-Command',
  `Compress-Archive -Path '${relDir}' -DestinationPath '${zipFull}' -CompressionLevel Optimal;` +
  `Compress-Archive -Path '${stage}\\*' -DestinationPath '${zipExe}' -CompressionLevel Optimal`], { stdio: 'inherit' });

console.log('=== 免费壳（strip + UPX）打包完成 ===');
console.log(out);
