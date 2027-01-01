// 校验静态构建产物（Vue 3 + Vite + Vue Bits，预渲染到 out/）是否包含应有内容、动效结构与正确链接
//
// 2027-01-01 官网前端改用 Vue Bits 动效重做（「熔金暗夜」主题）后同步：
//   · 构建从 Next 静态导出改为 Vite 多页构建（out/ 仍是纯静态目录，_next/static 放哈希资源；
//     HTML 由 scripts/prerender.mjs 写回正文，所以下面既能查 HTML 正文，也能查 JS/CSS）。
//   · 旧「新岁雅致风」浅色主题令牌与旧 Next 结构标记列入回归黑名单；
//   · 新增 Vue Bits 动效结构（Threads / Beams / Aurora / SplitText / BlurText / SpotlightCard /
//     TiltedCard / StarBorder / LogoLoop / GlareHover / GradientText ...）必须在 HTML 或 CSS 里真实出现；
//   · 2027-01-01 追加浅色主题（「晨光暖纸」，html[data-theme="light"]）并设为默认主题；
//     深色「熔金暗夜」保留为可切换主题。必须存在主题切换按钮、首帧主题脚本（kun_theme）、
//     浅色 CSS 令牌与默认 light 的首屏 HTML，且旧「新岁雅致风」浅色色值仍不得回流；
//   · 运营红线保持不变：QQ 群是唯一下载落点、不得出现直链 exe/Gitee、法务三页齐全、
//     接口与「内测中」关闭态在 JS 包内仍存在、「Rust 客户端限定」口径不丢。
const fs = require('fs');
const path = require('path');

const OUT = path.join(__dirname, '..', '_archive', 'website', 'out');
const html = fs.readFileSync(path.join(OUT, 'index.html'), 'utf8');

const STATIC_DIR = path.join(OUT, '_next', 'static');
const jsFiles = fs.existsSync(STATIC_DIR) ? fs.readdirSync(STATIC_DIR).filter((f) => f.endsWith('.js')) : [];
const cssFiles = fs.existsSync(STATIC_DIR) ? fs.readdirSync(STATIC_DIR).filter((f) => f.endsWith('.css')) : [];
const jsText = jsFiles.map((f) => fs.readFileSync(path.join(STATIC_DIR, f), 'utf8')).join('\n');
const cssText = cssFiles.map((f) => fs.readFileSync(path.join(STATIC_DIR, f), 'utf8')).join('\n');

// 首页正文（预渲染后的 HTML）必须存在的文案 / 结构 / 真实截图
const MUST_HAVE = [
  '把设备', '救回来',
  '十七个页面，收进一个窗口', '三块模块，覆盖全部功能',
  '四步走完一次刷机', '两条芯片线，同一套界面',
  '常见问题', '关于', '控制台', '无需额外运行时',
  '高通 / 联发科刷机工具', '下载安装', '三步开始使用',
  '能力全景', '刷写与擦除', '读取与备份', '专项与工具',
  'MTK BROM', '云端驱动', '命令行',
  'proto-marquee', 'proto-chip', 'caps-grid', 'mods-grid', 'mod-card',
  'flow-grid', 'shots-grid', 'win-body', 'shot-note',
  'release-card', 'release-log', 'plans-grid', 'plan-card', 'my-sub',
  'specs-card', 'records-grid', 'rust-note', 'h-section', 'faq-item', 'nav-ver',
  '/shots/device-home.png', '/shots/edl.png', '/shots/mtk.png',
  '/shots/tools.png', '/shots/settings.png',
  '清辞', '皓皓的小月', '小楠xiaonan', 'A.孤刃.刷机root救砖',
  'Rust 客户端限定',
  // Vue Bits 动效组件在预渲染 DOM 里留下的真实容器（不是手写仿制）
  'threads-canvas', 'tilted-card', 'star-border', 'logoloop',
  'spotlight-card', 'beams-canvas', 'aurora-canvas', 'scroll-reveal', 'gradient-text',
];

// 旧结构 / 旧主题回归护栏：这些标记属于被替换掉的 Next / 旧版设计，回来就说明旧代码或旧样式混入
const MUST_NOT_HAVE = [
  '__next', '_next/static/chunks',
  'hero-canvas', 'hero-chips', 'orbit-item', 'orbit-ring', 'deck-panel', 'scene-bridge',
  'hero-floor', 'hero-deck', 'sec-soft-dark', 'dotgrid',
  '免费开源', '全机型', '通常已自带', 'LoginModal',
];

// CSS 里必须存在的新主题令牌与 Vue Bits 样式（含 scoped SFC 编译后的类名）
const MUST_HAVE_IN_CSS = [
  '--bg:#07090c', '--ink:#f4eee4', '--gold:#f4b45f', '--red:#ff5a36', '--teal:#5fe3c0',
  '.threads-container', '.beams-container', '.aurora-container',
  '.split-parent', '.split-char-mask', '.blur-text', '.shiny-text',
  '.gradient-text', '.scroll-reveal', '.spotlight-card', '.tilted-card',
  '.glare-hover', '.logoloop', '.star-border',
  // 全局适配：BlurText 中文折行修复 & 点击星火容器
  '.blur-text>.inline-flex', '.spark-root',
  // 浅色主题「晨光暖纸」（CSS 压缩后属性选择器不带引号）
  'data-theme=light', '#f7f1e6', '#f2e9da', '#fffdf8', '#241a12', '#99510f',
  '[data-theme=light] .hero-threads', '[data-theme=light] .spotlight-card.sc-card',
  '.theme-toggle', '.theme-toggle__ico',
];

// 旧「新岁雅致风」浅色主题色与旧令牌：整站换肤后不得在 CSS / JS 里残留
const OLD_THEME_HEXES = [
  '#f6e7db', '#fbf1e7', '#efdccb', '#fffaf3', '#241713', '#5c453b', '#7d6558',
  '#b93327', '#96241b', '#e0705f', '#a67c3d', '#d8b98a', '#2e6b5e', '#24564b',
  '#0071e3', '#0060c0', '#0f172a', '#2563eb',
];
const OLD_CSS_TOKENS = ['--paper:', '--paper-2:', '--paper-3:', '--pine:', '--night:', '--blue:'];

const MUST_HAVE_IN_LEGAL = ['legal-top', 'legal-body'];
const LEGAL_PAGES = [
  { dir: 'privacy', attr: 'data-legal="privacy"', title: '隐私政策', minH2: 12 },
  { dir: 'terms', attr: 'data-legal="terms"', title: '用户协议', minH2: 13 },
  { dir: 'disclaimer', attr: 'data-legal="disclaimer"', title: '免责声明', minH2: 11 },
];

// JS 包内必须保留的接口 / 运营口径（客户端渲染逻辑，页面源码里看不到，只能查 bundle）
const MUST_HAVE_IN_JS = [
  '/api/app/version', '/api/site/info', '/api/app/limits',
  '/api/v2/subscription/plans', '/api/profile', 'kun_token',
  '内测中', '暂不开放下载', 'downloadEnabled', 'qun.qq.com',
  '/console/', '/privacy/', '/terms/', '/disclaimer/',
  'afdian.com',
  // 浅色主题切换逻辑 & 主题色
  'kun_theme', '切换到浅色主题', '切换到深色主题', '#f7f1e6',
];

let bad = 0;
const check = (ok, label) => {
  if (!ok) bad++;
  console.log((ok ? 'OK   ' : (label.startsWith('BAD') ? '' : 'MISS ')) + label);
};

console.log('--- 产物文件 ---');
for (const f of ['index.html', 'privacy/index.html', 'terms/index.html', 'disclaimer/index.html']) {
  check(fs.existsSync(path.join(OUT, f)), f);
}
for (const f of ['device-home.png', 'edl.png', 'mtk.png', 'tools.png', 'settings.png']) {
  check(fs.existsSync(path.join(OUT, 'shots', f)), 'shots/' + f);
}
check(jsFiles.length > 0, `_next/static JS 包（${jsFiles.join(', ')}）`);
check(cssFiles.length > 0, `_next/static CSS（${cssFiles.join(', ')}）`);

console.log('--- 首页必须包含 ---');
for (const s of MUST_HAVE) {
  const ok = html.includes(s);
  if (!ok) bad++;
  console.log((ok ? 'OK   ' : 'MISS ') + s);
}

console.log('--- 首页必须不存在（旧结构 / 旧文案 / 违规下载直链） ---');
for (const s of MUST_NOT_HAVE) {
  const found = html.includes(s);
  if (found) bad++;
  console.log((found ? 'BAD  ' : 'OK   ') + s);
}

console.log('--- CSS 新主题令牌 & Vue Bits 结构 ---');
for (const s of MUST_HAVE_IN_CSS) {
  const ok = cssText.includes(s);
  if (!ok) bad++;
  console.log((ok ? 'OK   ' : 'MISS ') + s);
}

console.log('--- 旧「新岁雅致风」浅色主题残留（CSS + JS） ---');
{
  const haystack = (cssText + '\n' + jsText).toLowerCase();
  for (const hex of OLD_THEME_HEXES) {
    const found = haystack.includes(hex);
    if (found) bad++;
    console.log((found ? 'BAD  ' : 'OK   ') + hex);
  }
  for (const tok of OLD_CSS_TOKENS) {
    const found = cssText.includes(tok);
    if (found) bad++;
    console.log((found ? 'BAD  ' : 'OK   ') + tok);
  }
}

console.log('--- 法务三页 ---');
for (const page of LEGAL_PAGES) {
  const fp = path.join(OUT, page.dir, 'index.html');
  const p = fs.readFileSync(fp, 'utf8');
  for (const s of MUST_HAVE_IN_LEGAL) {
    const ok = p.includes(s);
    if (!ok) bad++;
    console.log((ok ? 'OK   ' : 'MISS ') + page.dir + ' ← ' + s);
  }
  const probe = [
    ['data-legal', p.includes(page.attr)],
    ['标题「' + page.title + '」', p.includes(page.title)],
    ['更新日期 2026-12-26', p.includes('2026-12-26')],
    ['已预渲染正文 #app', /<div id="app">[\s\S]{500,}<\/div>/.test(p)],
    [`h2 ≥ ${page.minH2}（实际 ${(p.match(/<h2[\s>]/g) || []).length}）`, (p.match(/<h2[\s>]/g) || []).length >= page.minH2],
    ['legal-warn 提示框', p.includes('legal-warn')],
    ['站长邮箱链接', p.includes('mailto:2089449185@qq.com')],
    ['主题切换按钮', p.includes('theme-toggle')],
    ['首帧主题脚本（kun_theme）', p.includes('kun_theme')],
  ];
  for (const [label, ok] of probe) {
    if (!ok) bad++;
    console.log((ok ? 'OK   ' : 'MISS ') + page.dir + ' ← ' + label);
  }
}

console.log('--- JS 包接口 / 运营口径 ---');
for (const s of MUST_HAVE_IN_JS) {
  const ok = jsText.includes(s);
  if (!ok) bad++;
  console.log((ok ? 'OK   ' : 'MISS ') + s);
}

console.log('--- 主题（默认浅色「晨光暖纸」+ 可切深色「熔金暗夜」） ---');
{
  const probe = [
    ['首页 <html> 默认 data-theme="light"', /<html[^>]*data-theme="light"/.test(html)],
    ['首页默认浅色按钮状态（aria-label=切换到深色主题 / pressed=true）', html.includes('aria-label="切换到深色主题"') && html.includes('aria-pressed="true"')],
    ['首页含首帧主题脚本（kun_theme）', html.includes('kun_theme') && html.includes("localStorage.getItem('kun_theme')")],
    ['theme-color 默认浅色 #f7f1e6', html.includes('name="theme-color" content="#f7f1e6"')],
    ['深色主题仍可切换（JS 内 #07090c）', jsText.includes('#07090c')],
  ];
  for (const [label, ok] of probe) {
    if (!ok) bad++;
    console.log((ok ? 'OK   ' : 'MISS ') + label);
  }
}

console.log('--- 下载落点（QQ 群唯一） ---');
{
  const assetLinks = html.match(/href="[^"]*\/assets\/[^"]*"/g) || [];
  if (assetLinks.length) {
    bad++;
    console.log('BAD  出现 /assets 下载直链：' + assetLinks.join(' | '));
  } else {
    console.log('OK   不含任何 /assets 直链');
  }

  const anyExe = html.match(/href="[^"]*(?:\.exe|\.7z)"/g) || [];
  if (anyExe.length) {
    bad++;
    console.log('BAD  出现安装包直链：' + anyExe.join(' | '));
  } else {
    console.log('OK   不含 .exe / .7z 直链');
  }

  const gitee = /gitee\.com/i.test(html);
  if (gitee) bad++;
  console.log((gitee ? 'BAD  ' : 'OK   ') + '不含 Gitee mirror 直链');

  const qq = /qun\.qq\.com/.test(html);
  if (!qq) bad++;
  console.log((qq ? 'OK   ' : 'MISS ') + 'QQ 群落点存在');

  const openCta = html.includes('加入 QQ 群获取');
  if (!openCta) bad++;
  console.log((openCta ? 'OK   ' : 'MISS ') + '开放态下载 CTA「加入 QQ 群获取」');

  const closedCopy = jsText.includes('内测中') && jsText.includes('暂不开放下载');
  if (!closedCopy) bad++;
  console.log((closedCopy ? 'OK   ' : 'MISS ') + '关闭态文案（内测中 / 暂不开放下载）保留在 JS 内');
}

console.log('--- HTML 壳检查 ---');
{
  const hasInlineCss = /<style data-inlined-css=/.test(html);
  if (!hasInlineCss) bad++;
  console.log((hasInlineCss ? 'OK   ' : 'MISS ') + 'CSS 已内联进 HTML（inline-css.js）');

  const externalCssLink = /<link[^>]+rel="stylesheet"/.test(html);
  if (externalCssLink) bad++;
  console.log((externalCssLink ? 'BAD  ' : 'OK   ') + 'HTML 无阻塞式外链 stylesheet');

  const hasPreload = /<link[^>]+rel="modulepreload"/.test(html);
  console.log((hasPreload ? 'OK   ' : 'WARN ') + 'modulepreload 预加载共享 chunk');

  const inlineApp = /<div id="app">[\s\S]{200,}<\/div>\s*<\/body>/.test(html);
  if (!inlineApp) bad++;
  console.log((inlineApp ? 'OK   ' : 'MISS ') + '首页 #app 已写入静态预渲染正文');
}

console.log(bad === 0 ? '\nALL CHECKS PASSED' : `\n${bad} CHECK(S) FAILED`);
process.exit(bad === 0 ? 0 : 1);
