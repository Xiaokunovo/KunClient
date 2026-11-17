/**
 * 更新弹窗文案校验器（docs/release-process.md §6）——发版闸门之一。
 *
 * 用法：
 *   node tools/release-popup.js 3.0.1              # 校验 3.0.1（本地三处一致性）
 *   node tools/release-popup.js 3.0.1 --server     # 额外拉线上 /api/app/version 逐字核对
 *   node tools/release-popup.js 3.0.1 --json       # 机器可读输出
 *
 * 校验内容（§6.1–6.5）：
 *   1. 标题行固定「本次更新（<ver>，<日期>）：<一句话>」；一句话 ≤ 20 字；
 *   2. 只允许【增加】【删除】【优化】【修复】【已知问题】五个标签，顺序固定；
 *      其他【】标签一律 fail；
 *   3. 每条以「· 」开头，单条 ≤ 30 字（按 Unicode code point 计）；
 *   4. 全文 ≤ 20 行（含空行）、≤ 500 字（不含空白字符）；
 *   5. 必须有【已知问题】块（无问题也得写「本次无已知问题」）；
 *   6. 禁内部词（database.sqlite / envCheckEnabled / LegalVersion / …）；
 *   7. 三处一致：docs/releases/<ver>.update.txt = 官网 FALLBACK_VERSION.changelog（逐字）。
 *   （CHANGELOG.md 只要求有对应「## <ver>」小节；弹窗正文不进 git 的别处完整副本。）
 *
 * 退出码：0 = 通过；1 = 校验失败；2 = 参数/文件错误。
 */
'use strict';
const fs = require('fs');
const path = require('path');

const ROOT = path.resolve(__dirname, '..');
const args = process.argv.slice(2);
const ver = args.find(a => /^\d+\.\d+\.\d+$/.test(a));
const jsonMode = args.includes('--json');
const withServer = args.includes('--server');

if (!ver) {
  console.error('用法：node tools/release-popup.js <semver> [--server] [--json]');
  process.exit(2);
}

const problems = [];
const notes = [];
const ok = [];
const fail = (msg) => problems.push(msg);
const pass = (msg) => ok.push(msg);

// ── 读取 .update.txt ───────────────────────────────────────────────
const updatePath = path.join(ROOT, 'docs', 'releases', `${ver}.update.txt`);
if (!fs.existsSync(updatePath)) {
  console.error(`找不到 ${updatePath}`);
  process.exit(2);
}
const raw = fs.readFileSync(updatePath, 'utf8').replace(/\r\n/g, '\n').trim();
const lines = raw.split('\n');

// ── 码点计数（与人眼「字」的口径一致）───────────────────────────────
const runeLen = (s) => [...s].length;

// ── §6.2 行数 / 总字数 ──────────────────────────────────────────────
if (lines.length > 20) fail(`全文 ${lines.length} 行 > 20 行上限`);
else pass(`行数 ${lines.length} ≤ 20`);
const visibleChars = [...raw.replace(/\s/g, '')].length;
if (visibleChars > 500) fail(`总字数 ${visibleChars} > 500`);
else pass(`总字数 ${visibleChars} ≤ 500`);

// ── §6.1 标题行 ─────────────────────────────────────────────────────
const title = lines[0] || '';
const titleMatch = title.match(/^本次更新（(\d+\.\d+\.\d+)，(\d{4}-\d{2}-\d{2})）：(.+)$/);
if (!titleMatch) {
  fail(`标题行不符合固定格式「本次更新（<版本>，<日期>）：<一句话>」→ ${JSON.stringify(title)}`);
} else {
  if (titleMatch[1] !== ver) fail(`标题行版本 ${titleMatch[1]} ≠ 目标版本 ${ver}`);
  const hook = runeLen(titleMatch[3]);
  if (hook > 20) fail(`标题一句话 ${hook} 字 > 20 字`);
  else pass(`标题行格式正确（一句话 ${hook} 字）`);
}

// ── §6.1 五个标签：集合 + 顺序；§6.4 必须有【已知问题】────────────────
const TAG_ORDER = ['增加', '删除', '优化', '修复', '已知问题'];
const tagRe = /^【([^】]+)】$/;
const tags = [];
for (const line of lines) {
  const m = line.match(tagRe);
  if (m) tags.push(m[1]);
}
for (const t of tags) {
  if (!TAG_ORDER.includes(t)) fail(`非法标签【${t}】（只允许 ${TAG_ORDER.map(x => `【${x}】`).join(' ')}）`);
}
if (!tags.includes('已知问题')) fail('缺少【已知问题】块（必须有，无问题也要写「本次无已知问题」）');
const idxs = tags.filter(t => TAG_ORDER.includes(t)).map(t => TAG_ORDER.indexOf(t));
for (let i = 1; i < idxs.length; i++) {
  if (idxs[i] <= idxs[i - 1]) {
    fail(`标签顺序错误：${tags.join(' → ')}（固定顺序 ${TAG_ORDER.map(x => `【${x}】`).join(' → ')}）`);
    break;
  }
}
if (tags.length && problems.length === 0) pass(`标签集合与顺序正确（${tags.map(t => `【${t}】`).join(' ')}）`);

// ── §6.2 每条 ≤ 30 字，格式「· 开头」 ───────────────────────────────
let bulletCount = 0;
for (const [i, line] of lines.entries()) {
  if (line.startsWith('·') || line.startsWith('· ')) {
    bulletCount++;
    if (!line.startsWith('· ')) fail(`第 ${i + 1} 行：bullet 必须是「· 」（点+空格）→ ${JSON.stringify(line)}`);
    const n = runeLen(line.slice(2));
    if (n > 30) fail(`第 ${i + 1} 行：${n} 字 > 30 字 → ${JSON.stringify(line)}`);
  } else if (/^(•|-|\*)\s/.test(line)) {
    fail(`第 ${i + 1} 行：bullet 用了非「· 」符号 → ${JSON.stringify(line)}`);
  }
}
if (bulletCount === 0) fail('没有任何 bullet 条目（每段至少一条，或有【已知问题】块写「本次无已知问题」）');
else pass(`${bulletCount} 条 bullet，全部 ≤ 30 字`);

// ── §6.3 禁内部词 ────────────────────────────────────────────────────
const BANNED = [
  'database.sqlite', 'sql.js', 'sigGuard', 'webhookPublicKey', 'envCheckEnabled',
  'LegalVersion', 'AppSettings', 'app_settings', 'build-release', 'release-check',
  'release-client', 'release-popup', 'migrate', 'v4 迁移', 'PIPL', 'force_update',
  'min_client_version', 'minVersion', 'pm2', 'silently', 'dry-run',
];
for (const word of BANNED) {
  if (raw.includes(word)) fail(`出现内部词「${word}」——弹窗是给用户看的`);
}
if (problems.length === 0) pass('无内部词');

// ── §6.6 两处逐字一致：.update.txt = 官网 FALLBACK_VERSION.changelog ─
const dataTs = path.join(ROOT, '_archive', 'website', 'src', 'lib', 'data.ts');
let siteChangelog = null;
if (fs.existsSync(dataTs)) {
  const s = fs.readFileSync(dataTs, 'utf8');
  const anchor = s.indexOf('FALLBACK_VERSION');
  if (anchor < 0) {
    fail('data.ts 找不到 FALLBACK_VERSION');
  } else {
    const seg = s.slice(anchor);
    const q = seg.indexOf('changelog: "');
    if (q < 0) {
      fail('FALLBACK_VERSION 里找不到 changelog 字符串');
    } else {
      let i = q + 'changelog: "'.length;
      let out = '';
      while (i < seg.length) {
        const ch = seg[i];
        if (ch === '\\') { out += seg[i + 1] === 'n' ? '\n' : seg[i + 1]; i += 2; continue; }
        if (ch === '"') break;
        out += ch; i++;
      }
      siteChangelog = out.replace(/\r\n/g, '\n').trim();
    }
  }
  const siteVerMatch = s.match(/FALLBACK_VERSION[\s\S]*?version: "([^"]+)"/);
  const siteVer = siteVerMatch ? siteVerMatch[1] : null;
  if (siteVer && siteVer !== ver) {
    notes.push(`FALLBACK_VERSION=${siteVer} ≠ ver=${ver}（官网只展示最新版本），跳过官网逐字一致性检查`);
  } else if (siteChangelog !== null) {
    if (siteChangelog === raw) pass('官网 FALLBACK_VERSION.changelog 与 .update.txt 逐字一致');
    else fail('官网 FALLBACK_VERSION.changelog 与 .update.txt 不一致（§6.6 三处一致，逐字）');
  }
} else {
  notes.push('未找到 _archive/website/src/lib/data.ts，跳过官网一致性检查');
}

// ── CHANGELOG.md 必须有对应小节 ───────────────────────────────────────
const changelogPath = path.join(ROOT, 'CHANGELOG.md');
if (fs.existsSync(changelogPath)) {
  const c = fs.readFileSync(changelogPath, 'utf8');
  if (new RegExp(`^## ${ver.replace(/\./g, '\\.')}(\\s|：|:)`, 'm').test(c)) {
    pass(`CHANGELOG.md 有「## ${ver}」小节`);
  } else {
    fail(`CHANGELOG.md 缺少「## ${ver}」小节`);
  }
} else {
  notes.push('未找到 CHANGELOG.md');
}

// ── 可选：线上 /api/app/version 逐字核对 ──────────────────────────────
function fetchText(url) {
  return new Promise((resolve, reject) => {
    const get = url.startsWith('https') ? require('https').get : require('http').get;
    get(url, { headers: { 'User-Agent': `KunClient/${ver}` } }, (res) => {
      let b = ''; res.on('data', d => (b += d)); res.on('end', () => resolve({ status: res.statusCode, body: b }));
    }).on('error', reject);
  });
}

(async () => {
  if (withServer) {
    try {
      const r = await fetchText((process.env.LIVE_BASE || 'https://kunawa.cn') + '/api/app/version');
      const v = JSON.parse(r.body).data;
      const live = String(v.changelog || '').replace(/\r\n/g, '\n').trim();
      if (v.version !== ver) fail(`线上 version=${v.version} ≠ ${ver}`);
      else pass(`线上 version = ${ver}`);
      if (live === raw) pass('线上 changelog 与 .update.txt 逐字一致');
      else fail('线上 changelog 与 .update.txt 不一致（§6.6 出口未达成）');
    } catch (e) {
      fail(`线上核对失败：${e.message}`);
    }
  }

  const report = {
    version: ver,
    file: path.relative(ROOT, updatePath),
    lines: lines.length,
    chars: visibleChars,
    bullets: bulletCount,
    tags,
    ok,
    problems,
    notes,
    passed: problems.length === 0,
  };

  if (jsonMode) {
    console.log(JSON.stringify(report, null, 2));
  } else {
    for (const m of ok) console.log(`  ✓ ${m}`);
    for (const m of notes) console.log(`  · ${m}`);
    if (problems.length) {
      console.error('');
      for (const m of problems) console.error(`  ✗ ${m}`);
      console.error(`\n✗ ${ver} 弹窗文案不合格（${problems.length} 项）。发版已拦截。`);
    } else {
      console.log(`\n✓ ${ver} 弹窗文案合格（${lines.length} 行 / ${visibleChars} 字）。`);
    }
  }
  process.exit(problems.length ? 1 : 0);
})();
