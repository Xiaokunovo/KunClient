// 控制台自检工具（2026-11-17 起：单文件三件套）
// 用法：node check-console.js
//
// 结构（方向 A「仪器稿」，见 docs/ui-instrument-2026-11.md §3.2）：
//   console/index.html   结构 + 首帧脚本
//   console/console.css  全部样式（单一浅色主题，无 data-theme 切换）
//   console/console.js   全部逻辑（一个 IIFE，无 import/export，无构建步骤）
//
// 检查项：
//   1. console.js 语法（CommonJS 解析 —— 单文件不再用 ESM）
//   2. 所有 data-act / data-change / data-input / data-submit 都有对应注册
//   3. 所有 getElementById('id') / $('id') 引用的 id 在 index.html 里存在
//   4. 无 emoji
//   5. 无旧色
//   6. 关键功能标记齐全（banned-ips / client-logs / LEGAL_VERSION / crossBorderConsent …）
//   7. 结构护栏：三件套齐全、无 css.v2/js.v2 残留、无 data-theme 分支
const fs = require('fs');
const path = require('path');
const os = require('os');
const { spawnSync } = require('child_process');

// 2026-10-22 起 server/ 归档到 _archive/：与 check-server.js 同一套回落。
function resolveConsoleDir() {
  const candidates = [
    path.join(__dirname, '..', 'server', 'console'),
    path.join(__dirname, '..', '_archive', 'server', 'console'),
  ];
  for (const d of candidates) if (fs.existsSync(path.join(d, 'index.html'))) return d;
  console.error('找不到控制台目录（已试过：\n  ' + candidates.join('\n  ') + '）');
  process.exit(2);
}

const ROOT = resolveConsoleDir();
const HTML = path.join(ROOT, 'index.html');
const CSS = path.join(ROOT, 'console.css');
const JS = path.join(ROOT, 'console.js');

let fail = 0;
const ok = (m) => console.log('  OK   ' + m);
const bad = (m) => { fail++; console.log('  FAIL ' + m); };

for (const [label, p] of [['index.html', HTML], ['console.css', CSS], ['console.js', JS]]) {
  if (!fs.existsSync(p)) {
    console.error(`缺少 ${label}：${p}`);
    console.error('控制台自 2026-11-17 起是单文件三件套（index.html + console.css + console.js）。');
    process.exit(2);
  }
}

const html = fs.readFileSync(HTML, 'utf8');
const css = fs.readFileSync(CSS, 'utf8');
const js = fs.readFileSync(JS, 'utf8');
const all = html + '\n' + css + '\n' + js;

// ---- 1. 语法（单文件、非 ESM）----
{
  const tmp = path.join(os.tmpdir(), 'kc-check-' + process.pid + '.js');
  fs.writeFileSync(tmp, js);
  const r = spawnSync(process.execPath, ['--check', tmp], { encoding: 'utf8' });
  fs.rmSync(tmp, { force: true });
  // 受限沙箱里 spawn 带管道会 EPERM（status=null 且 stderr 为空）—— 那不是语法错误，
  // 不能报成「语法错误：」。退回同进程的 vm.Script 编译，断言语义与 --check 一致。
  const spawnBlocked = r.status === null && !String(r.stderr || '').trim();
  let syntaxOk = r.status === 0;
  let syntaxMsg = String(r.stderr || '').split('\n').slice(0, 3).join(' | ');
  if (spawnBlocked) {
    try {
      new (require('vm').Script)(js, { filename: JS });
      syntaxOk = true;
    } catch (e) {
      syntaxOk = false;
      syntaxMsg = '（spawn 受限，改用 vm.Script 编译）' + (e && e.message);
    }
  }
  if (!syntaxOk) {
    bad('console.js 语法错误：' + syntaxMsg);
  } else {
    ok('console.js 语法通过（' + js.split('\n').length + ' 行' + (spawnBlocked ? '，vm.Script 编译' : '') + '）');
  }
}

// ---- 2. 动作注册 ----
{
  // 注册表写法：act('name', fn)。同时也接受 registerActions({'name': fn}) 这种旧写法，
  // 以防将来有人把某些动作汇总成对象再注册。
  const registered = new Set();
  for (const m of js.matchAll(/\bact\(\s*['"]([A-Za-z0-9_.]+)['"]/g)) registered.add(m[1]);
  for (const m of js.matchAll(/(?:registerActions|ACTIONS)\s*\(\s*\{([\s\S]*?)\}\s*\)/g)) {
    for (const k of m[1].matchAll(/['"]([a-z][A-Za-z0-9]*\.[A-Za-z0-9_]+)['"]\s*:/g)) registered.add(k[1]);
  }
  const attrs = ['data-act', 'data-change', 'data-input', 'data-submit'];
  const used = new Set();
  for (const a of attrs) {
    for (const m of all.matchAll(new RegExp(a + '="([a-zA-Z0-9_.]+)"', 'g'))) used.add(m[1]);
  }
  const miss = [...used].filter((x) => !registered.has(x));
  miss.length ? bad('未注册的交互动作: ' + miss.join(', '))
    : ok(`交互动作全部已注册（${used.size} 个）`);
  if (!registered.size) bad('动作注册表为空 —— act() 一个都没解析到');
}

// ---- 3. getElementById / $('id') 引用 ----
{
  const ids = new Set([...html.matchAll(/\bid="([A-Za-z0-9_-]+)"/g)].map((m) => m[1]));
  // 视图模板里也会生成带 id 的节点（弹窗内、动态表格行），这些同样算「存在」。
  for (const m of js.matchAll(/\bid="([A-Za-z0-9_-]+)"/g)) ids.add(m[1]);
  // 动态拼接的 id（'fs-' + n / 'pn-' + code）按前缀放行 —— 后缀是服务端数据，静态查不出来。
  // db = 数据库整理卡片里由 numRow(label, id, ...) 生成的输入框 id（id 是函数参数，不是字面量）。
  const DYNAMIC_PREFIX = /^(fs|fr|pn|pp|ar|us|bnStat|acc|tg|cl|sub|env|bn|plan|key|fb|mu|au|dev|tfa|db)/;
  const used = new Set();
  for (const m of js.matchAll(/getElementById\(\s*'([A-Za-z0-9_-]+)'\s*\)/g)) used.add(m[1]);
  for (const m of js.matchAll(/\$\(\s*'([A-Za-z0-9_-]+)'\s*\)/g)) used.add(m[1]);
  const miss = [...used].filter((i) => !ids.has(i) && !DYNAMIC_PREFIX.test(i));
  miss.length ? bad('引用了不存在的元素 id: ' + miss.join(', '))
    : ok(`getElementById 引用全部存在（${used.size} 个）`);
}

// ---- 4. emoji ----
{
  // ⚠️ 只查**会显示给用户的内容**：注释里的 🔴 是团队约定标记（本文件自己也在用），
  //    不该判成「页面含 emoji」。先剥掉 CSS/JS 注释再查。
  const visible = all
    .replace(/\/\*[\s\S]*?\*\//g, '')          // /* … */
    .replace(/(^|[^:])\/\/[^\n]*/g, '$1');     // // …（避开 http://）
  const emojiRe = /[\u{1F300}-\u{1FAFF}\u{2600}-\u{27BF}\u{2B00}-\u{2BFF}\u{FE0F}]/gu;
  const hits = [...visible.matchAll(emojiRe)].map((m) => m[0]);
  hits.length ? bad('页面仍含 emoji: ' + [...new Set(hits)].join(' '))
    : ok('无 emoji 残留（注释不计）');
}

// ---- 5. 旧色回归护栏 ----
{
  //   v1 蓝 #2D7AF0 / #0067c0 / #2f8bff
  //   v2 墨绿 #0F6B4F / #0C5A45 / #17835F / #2E9E73 / #1E8F63 / #45B183 / #4FB88A / #E6F2EB
  //   v5/v6 淡蓝强调 #7ab8f3 / 品牌蓝 #0071e3
  //   仪器稿（方向 A）酸性黄 #d6f24a / 墨黑 #12140f / 纸白 #f2f2ee
  //   v6 深色三档 #0c0e11 #14171b #191d22
  //
  // 🔴 2026-11-17 v7 说明：#f6f7f9 曾因是 v6 工作台底色而被禁，
  //    但 v7 起它是**客户端 ThemeManager.Bg 的正式值**（kLightTokens），
  //    官网 globals.css 与 console.css 都用它 —— 再禁会把正确实现判成违规。
  //    所以从名单里移除，并同时禁止仪器稿那一版的值。
  //
  // 🔴 2026-12-12 Apple 风格重写：#0071e3 从黑名单移除 ——
  //    它现在是本版的**基准强调色**（apple.com 的蓝），留着会永远误报。
  //    同时把 v7「与客户端一致」那套令牌补进黑名单，防止旧主题趁机回流。
  const OLD = ['#2D7AF0', '#0067c0', '#2f8bff',
    '#0F6B4F', '#0C5A45', '#17835F', '#2E9E73', '#1E8F63', '#45B183', '#4FB88A', '#E6F2EB',
    '#7ab8f3', '#0062c4', '#e9f2fd',
    '#d6f24a', '#12140f', '#f2f2ee', '#fbfbf8', '#7d8274', '#4c5045',
    '#0c0e11', '#14171b', '#191d22', '#1e232a',
    // v7「与客户端一致」的令牌（2026-12-12 起被 Apple 体系替换）
    '#0f172a', '#475467', '#667085', '#98a2b3', '#2563eb', '#1d4ed8',
    '#eff4ff', '#f6f7f9', '#e4e7ec', '#eef1f5', '#d0d5dd', '#f1f4f8', '#f8fafc',
    '#087443', '#b54708', '#b42318', '#ecfdf3', '#fffaeb', '#fef3f2',
    'data-theme="dark"', 'kun_theme'];
  const lower = all.toLowerCase();
  const res = OLD.filter((c) => lower.includes(c.toLowerCase()));
  res.length ? bad('仍有旧色 / 旧主题残留: ' + res.join(' '))
    : ok(`无旧色残留（查了 ${OLD.length} 个）`);
}

// ---- 6. 关键功能标记 ----
{
  const marks = [
    'banned-ips',                 // IP 封禁
    'client-logs',                // 客户端日志
    'sec.logDelSelected',         // 客户端日志多选批量删除
    'batch-delete',               // 批量删除接口路径
    'LEGAL_VERSION',              // 注册法务版本
    'crossBorderConsent',         // PIPL 个人信息出境单独同意
    '2FA_REQUIRED',               // 登录二次验证
    '2FA_TICKET_INVALID',         // ticket 失效回密码页
    'rCross',                     // 出境勾选框
    'QQ_GROUP_URL',               // 下载唯一入口
    'kun_rail',                   // 侧栏折叠持久化
    'user/account/delete',        // 账号自助注销（仅控制台，客户端不提供）
    // 2026-12-12 刷机记录只支持 Rust 客户端上报：
    //   'flash-records' 是接口路径标记；
    //   '仅 Rust 客户端上报' 是对外口径 —— 少了它，用户会以为「记录丢了」。
    'flash-records', '仅 Rust 客户端上报',
  ];
  const miss = marks.filter((m) => !all.includes(m));
  miss.length ? bad('缺失关键功能标记: ' + miss.join(', '))
    : ok('封禁 / 日志 / 法务 / 出境同意 / 2FA 标记齐全');
  // LEGAL_VERSION 必须与服务端一致（当前 v8 免费版条款）—— 改版本号要连服务端一起改。
  if (!/LEGAL_VERSION\s*=\s*8\b/.test(js)) bad('LEGAL_VERSION 必须仍为 8');
}

// ---- 7. 结构护栏 ----
{
  // 只做浅色：不许有主题切换的**代码**。注释里解释「为什么没有 data-theme」是允许的，
  // 所以先把注释剥掉再查 —— 否则一句说明性注释就会把护栏变成噪声。
  const stripBlock = (s) => s.replace(/\/\*[\s\S]*?\*\//g, '');
  const code = [
    stripBlock(html.replace(/<!--[\s\S]*?-->/g, '')),
    stripBlock(css),
    stripBlock(js),
  ].join('\n');
  const themeHits = ['prefers-color-scheme', 'data-theme', 'kun_theme', 'shell.theme', 'toggleTheme']
    .filter((s) => code.includes(s));
  themeHits.length ? bad('仍残留主题切换相关代码: ' + themeHits.join(', '))
    : ok('单一浅色主题（无 data-theme / 无主题切换）');

  // 旧目录必须已经删干净
  const staleDirs = ['css.v2', 'js.v2'].filter((d) => fs.existsSync(path.join(ROOT, d)));
  staleDirs.length ? bad('旧目录未删除: ' + staleDirs.join(', '))
    : ok('css.v2 / js.v2 已删除');

  // 引用必须是 ./console.css 与 ./console.js（线上 express.static 挂在 /console/）
  const cssRef = /<link rel="stylesheet" href="\.\/console\.css">/.test(html);
  const jsRef = /<script src="\.\/console\.js" defer><\/script>/.test(html);
  (cssRef && jsRef) ? ok('index.html 引用 ./console.css + ./console.js')
    : bad('index.html 必须引用 ./console.css 与 ./console.js（相对路径，不带 .v2）');

  if (/<script[^>]*type="module"/.test(html)) bad('index.html 仍有 type="module"（应改为普通 defer 脚本）');

  // 不许把变量拼进 onclick 字面量
  if (/onclick=/i.test(all)) bad('出现 onclick= 内联事件（必须走 data-act 委托）');
  else ok('无 onclick 内联事件');

  // 深色令牌区必须没了
  if (/\[data-theme/.test(css)) bad('console.css 仍有 [data-theme] 分段');
  else ok('console.css 无 [data-theme] 分段');
}

console.log(fail ? `\n${fail} 项检查失败` : '\n全部检查通过');
process.exit(fail ? 1 : 0);
