#!/usr/bin/env node
/**
 * release-check.js — KunClient 发版前一致性校验
 *
 * 版本号散落在多处（version.h / CMakeLists / app.rc / 官网 FALLBACK_VERSION /
 * CHANGELOG / docs/releases），而且历史上已经出现过「同版本两套号」的事故。
 * 这个脚本只读、不写；不过 = 不许发版。
 *
 * 用法：
 *   node tools/release-check.js                 # 校验 version.h 里的版本
 *   node tools/release-check.js 2.3.6           # 校验指定版本
 *   node tools/release-check.js --artifacts     # 额外要求 dist-static 产物已就绪
 *   node tools/release-check.js --allow-missing-notes   # 历史版本回溯时放宽文档检查
 *
 * 退出码：0 = 全部通过（允许警告）；1 = 存在硬错误。
 */
'use strict';

const fs = require('fs');
const path = require('path');
const { execFileSync } = require('child_process');

const ROOT = path.resolve(__dirname, '..');
const SRC = path.join(ROOT, 'src', 'cpp');

const argv = process.argv.slice(2);
const requireArtifacts = argv.includes('--artifacts');
const allowMissingNotes = argv.includes('--allow-missing-notes');

const errors = [];
const warnings = [];
const ok = (msg) => console.log(`  \x1b[32mPASS\x1b[0m ${msg}`);
const warn = (msg) => { warnings.push(msg); console.log(`  \x1b[33mWARN\x1b[0m ${msg}`); };
const fail = (msg) => { errors.push(msg); console.log(`  \x1b[31mFAIL\x1b[0m ${msg}`); };

function readText(file) {
  try { return fs.readFileSync(file, 'utf8'); } catch (e) { fail(`${path.relative(ROOT, file)}: 读不到（${e.message}）`); return null; }
}
function check(cond, passMsg, failMsg) {
  if (cond) ok(passMsg); else fail(failMsg);
}

// ── 定位版本号 ───────────────────────────────────────────────────────────────
const versionH = readText(path.join(SRC, 'kc', 'version.h')) || '';
const verArg = argv.find((a) => !a.startsWith('--'));
const fromH = (versionH.match(/kVersionString\s*=\s*"([0-9]+\.[0-9]+\.[0-9]+)"/) || [])[1] || '';
if (!fromH) fail('version.h 里找不到 kVersionString');
const ver = verArg || fromH;
console.log(`[release-check] 目标版本：${ver}\n`);

// ── 1) version.h 自洽 ─────────────────────────────────────────────────────────
console.log('── version.h ──');
const nums = (versionH.match(/kVersion(?:Major|Minor|Patch)\s*=\s*(\d+);/g) || [])
  .map((s) => Number((s.match(/\d+/) || [0])[0]));
if (nums.length === 3) {
  check(nums.join('.') === ver, `kVersionMajor/Minor/Patch 与 kVersionString 一致（${ver}）`,
    `kVersion* 是 ${nums.join('.')}，kVersionString 是 ${ver}`);
} else {
  fail('version.h 里 kVersionMajor/Minor/Patch 常量数量不对');
}
check(versionH.includes(`"KunClient/${ver}"`), `kUserAgent 带 "KunClient/${ver}"`,
  'kUserAgent 与 kVersionString 不一致（服务端版本闸门靠它识别客户端）');

// ── 2) CMakeLists.txt ─────────────────────────────────────────────────────────
console.log('── CMakeLists.txt ──');
const cmake = readText(path.join(SRC, 'CMakeLists.txt')) || '';
const cmakeVer = (cmake.match(/project\(KunClient VERSION\s+([0-9.]+)\s+LANGUAGES CXX\)/) || [])[1] || '';
check(cmakeVer === ver, `project(KunClient VERSION ${ver})`,
  `CMakeLists project() 是 ${cmakeVer || '读不到'}，期望 ${ver}`);

// ── 3) app.rc（exe 的 Windows 版本信息资源）───────────────────────────────────
console.log('── resources/app.rc ──');
const rc = readText(path.join(SRC, 'resources', 'app.rc')) || '';
const comma = ver.split('.').join(',') + ',0';
check(rc.includes(`FILEVERSION ${comma}`), `FILEVERSION ${comma}`,
  'app.rc 的 FILEVERSION 与版本不一致');
check(rc.includes(`PRODUCTVERSION ${comma}`), `PRODUCTVERSION ${comma}`,
  'app.rc 的 PRODUCTVERSION 与版本不一致');
check(new RegExp(`VALUE "FileVersion", "${ver.replace(/\./g, '\\.')}"`).test(rc), `FileVersion "${ver}"`,
  'app.rc 的 FileVersion 字符串与版本不一致');

// ── 4) 官网 FALLBACK_VERSION（只警告：发布制作时它不该提前领先用户已见版本）──
console.log('── 官网 FALLBACK_VERSION ──');
const dataTs = readText(path.join(ROOT, '_archive', 'website', 'src', 'lib', 'data.ts')) || '';
const webVer = (dataTs.match(/FALLBACK_VERSION[^]*?version:\s*"([0-9.]+)"/) || [])[1] || '';
if (!webVer) {
  warn('官网 FALLBACK_VERSION 读不到（data.ts 结构可能变了）');
} else if (webVer !== ver) {
  warn(`官网 FALLBACK_VERSION=${webVer} ≠ ${ver}（发布后若掉队会停在旧兜底；发版时用 set-version.js 同步）`);
} else {
  ok(`官网 FALLBACK_VERSION 已是 ${ver}`);
}

// ── 5) 文档落点：CHANGELOG.md + docs/releases/<ver>.* ─────────────────────────
console.log('── 发布文档 ──');
const changelog = readText(path.join(ROOT, 'CHANGELOG.md')) || '';
check(changelog.includes(`## ${ver}`), `CHANGELOG.md 有 ## ${ver} 条目`,
  `CHANGELOG.md 缺少 ## ${ver} 条目（发版前必须补）`);

const relMd = path.join(ROOT, 'docs', 'releases', `${ver}.md`);
const relTxt = path.join(ROOT, 'docs', 'releases', `${ver}.update.txt`);
for (const [file, label] of [[relMd, '发版说明'], [relTxt, '更新弹窗文案']]) {
  if (fs.existsSync(file)) ok(`${label} 存在：docs/releases/${path.basename(file)}`);
  else if (allowMissingNotes) warn(`${label} 缺失：docs/releases/${path.basename(file)}`);
  else fail(`${label} 缺失：docs/releases/${path.basename(file)}`);
}

// 更新弹窗文案不该混进内部笔记：粗略扫一下明显不该外发的字样。
if (fs.existsSync(relTxt)) {
  const txt = fs.readFileSync(relTxt, 'utf8');
  const bad = ['开发者后台', 'webhookPublicKey', 'jwt_secret', 'database.sqlite', 'SIG_REQUIRED', 'private_key'];
  const hit = bad.filter((b) => txt.includes(b));
  if (hit.length) warn(`更新弹窗文案含内部字样：${hit.join('、')}（确认是否适合公开发布）`);
  else ok('更新弹窗文案未发现明显内部字样');
}

// ── 6) git 指纹 ──────────────────────────────────────────────────────────────
console.log('── git ──');
try {
  const tags = execFileSync('git', ['tag', '--list', `v${ver}`], { encoding: 'utf8' }).trim();
  warn(tags ? `tag v${ver} 已存在（这个版本可能已经发过了）` : `tag v${ver} 尚未打`);
} catch {
  warn('git tag 读取失败（不是 git 仓库？）');
}

// ── 7) 产物（--artifacts 才硬要求）──────────────────────────────────────────
console.log('── 产物 ──');
const dist = path.join(SRC, 'dist-static');
const artifacts = [
  `KunClient-${ver}.exe`,
  `KunClient-Setup-${ver}.exe`,
  `KunClient-${ver}.exe.sig.json`,
  `KunClient-Setup-${ver}.exe.sig.json`,
];
for (const name of artifacts) {
  const file = path.join(dist, name);
  if (fs.existsSync(file)) ok(`${name}（${(fs.statSync(file).size / 1024 / 1024).toFixed(2)} MB）`);
  else if (requireArtifacts) fail(`缺少产物：${path.relative(ROOT, file)}`);
  else warn(`产物未就绪：${name}（构建后应出现）`);
}

// ── 结论 ─────────────────────────────────────────────────────────────────────
console.log('\n══════════════════════════════════════════');
console.log(`release-check ${ver}: ${errors.length ? '\x1b[31m' + errors.length + ' 错误' : '\x1b[32m无错误'} / ${warnings.length} 警告`);
if (errors.length) process.exit(1);
console.log('══════════════════════════════════════════');
