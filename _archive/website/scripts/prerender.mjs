/**
 * 构建后静态预渲染（Vue SPA/MPA → 可被爬虫与非 JS 客户端直接读取的完整 HTML）
 *
 * 背景：官网视觉已改为 Vue 3 + Vite + Vue Bits 动效。纯客户端渲染的 HTML 只有一个
 * `<div id="app"></div>`，会让：
 *   · 搜索引擎 / 社交卡片抓取不到正文（旧站 Next 静态导出是含正文的）；
 *   · tools/deploy-website.js 线上探测（grep「把设备 / EDL 9008 / MTK BROM」）失败；
 *   · tools/check-out.js 无法从产物 HTML 校验内容护栏。
 *
 * 做法：vite build → inline-css.js 之后，用无头 Chrome 以 prefers-reduced-motion
 * 打开 out/ 的四个页面（动效组件在 reduced-motion 下走终态、不拆字/不停留在隐藏帧），
 * 滚动一遍触发视口内组件，再把 `#app` 的已渲染 innerHTML 写回对应 HTML 文件。
 * 运行时 Vue 仍照常 createApp().mount('#app')（清空容器后接管），行为不变。
 *
 * 可用 SKIP_PRERENDER=1 跳过（仅本地调试）；找不到浏览器会显式失败，避免静默产出空壳。
 */
import { chromium } from 'playwright-core';
import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const OUT = path.resolve(__dirname, '..', 'out');

if (process.env.SKIP_PRERENDER === '1') {
  console.log('SKIP_PRERENDER=1，跳过静态预渲染');
  process.exit(0);
}

if (!fs.existsSync(path.join(OUT, 'index.html'))) {
  console.error(`[prerender] 找不到 ${OUT}/index.html，请先执行 vite build`);
  process.exit(1);
}

const ROUTES = [
  { url: '/', file: 'index.html', must: ['把设备', 'EDL 9008', 'MTK BROM', '十七个页面，收进一个窗口'] },
  { url: '/privacy/', file: 'privacy/index.html', must: ['隐私政策', 'legal-body'] },
  { url: '/terms/', file: 'terms/index.html', must: ['用户协议', 'legal-body'] },
  { url: '/disclaimer/', file: 'disclaimer/index.html', must: ['免责声明', 'legal-body'] }
];

const MIME = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.mjs': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.json': 'application/json; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.webp': 'image/webp',
  '.ico': 'image/x-icon',
  '.txt': 'text/plain; charset=utf-8'
};

function startStaticServer() {
  const server = http.createServer((req, res) => {
    try {
      const u = new URL(req.url || '/', 'http://127.0.0.1');
      let rel = decodeURIComponent(u.pathname);
      if (rel.endsWith('/')) rel += 'index.html';
      let fp = path.resolve(OUT, '.' + rel);
      if (fp !== OUT && !fp.startsWith(OUT + path.sep)) {
        res.writeHead(403);
        res.end('forbidden');
        return;
      }
      if (fs.existsSync(fp) && fs.statSync(fp).isDirectory()) {
        const idx = path.join(fp, 'index.html');
        if (fs.existsSync(idx)) {
          res.writeHead(302, { Location: u.pathname + '/' + u.search });
          res.end();
          return;
        }
      }
      if (!fs.existsSync(fp) || !fs.statSync(fp).isFile()) {
        res.writeHead(404, { 'Content-Type': 'text/plain; charset=utf-8' });
        res.end('not found');
        return;
      }
      res.writeHead(200, {
        'Content-Type': MIME[path.extname(fp).toLowerCase()] || 'application/octet-stream',
        'Cache-Control': 'no-store'
      });
      fs.createReadStream(fp).pipe(res);
    } catch (e) {
      res.writeHead(500, { 'Content-Type': 'text/plain; charset=utf-8' });
      res.end(String(e));
    }
  });
  return new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => resolve(server));
  });
}

function findBrowser() {
  const candidates = [
    process.env.CHROME_PATH,
    process.env.PUPPETEER_EXECUTABLE_PATH,
    'C:/Program Files/Google/Chrome/Application/chrome.exe',
    'C:/Program Files (x86)/Google/Chrome/Application/chrome.exe',
    'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',
    'C:/Program Files/Microsoft/Edge/Application/msedge.exe',
    '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
    '/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge',
    '/usr/bin/google-chrome',
    '/usr/bin/google-chrome-stable',
    '/usr/bin/chromium',
    '/usr/bin/chromium-browser'
  ].filter(Boolean);
  return candidates.find((p) => fs.existsSync(p)) || null;
}

const server = await startStaticServer();
const { port } = server.address();
const base = `http://127.0.0.1:${port}`;

const executablePath = findBrowser();
if (!executablePath) {
  server.close();
  console.error('[prerender] 未找到 Chrome / Edge。请设置 CHROME_PATH 或安装浏览器后重试（仅调试可 SKIP_PRERENDER=1）。');
  process.exit(1);
}

const browser = await chromium.launch({
  executablePath,
  headless: true,
  args: ['--enable-unsafe-swiftshader', '--ignore-gpu-blocklist', '--disable-gpu-sandbox', '--hide-scrollbars']
});

let failed = 0;
try {
  const context = await browser.newContext({
    viewport: { width: 1440, height: 900 },
    deviceScaleFactor: 1,
    reducedMotion: 'reduce'
  });

  for (const route of ROUTES) {
    const page = await context.newPage();
    const pageErrors = [];
    page.on('pageerror', (e) => pageErrors.push(e.message));
    await page.goto(base + route.url, { waitUntil: 'networkidle', timeout: 60000 });
    await page.waitForFunction(() => (document.querySelector('#app')?.childElementCount || 0) > 0, null, { timeout: 20000 });
    await page.evaluate(() => (document.fonts ? document.fonts.ready.then(() => true) : true));
    // 滚一遍触发视口内组件（CountUp / ScrollReveal / BlurText ...）进入终态
    await page.evaluate(async () => {
      const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
      const step = Math.round(window.innerHeight * 0.8);
      const h = document.documentElement.scrollHeight;
      for (let y = 0; y <= h; y += step) {
        window.scrollTo(0, y);
        await sleep(70);
      }
      window.scrollTo(0, h);
      await sleep(300);
      // 回到顶部再快照：避免静态首屏里导航高亮停在最后一项、回到顶部按钮常显
      window.scrollTo(0, 0);
      await sleep(650);
    });
    await page.waitForTimeout(350);
    const appHtml = await page.evaluate(() => document.querySelector('#app')?.innerHTML || '');
    await page.close();

    const file = path.join(OUT, route.file);
    const raw = fs.readFileSync(file, 'utf8');
    if (!raw.includes('<div id="app"></div>')) {
      console.error(`[prerender] ${route.file} 中找不到 <div id="app"></div>，跳过`);
      failed++;
      continue;
    }
    if (!appHtml || appHtml.length < 200) {
      console.error(`[prerender] ${route.url} 渲染结果为空`);
      failed++;
      continue;
    }
    const out = raw.replace('<div id="app"></div>', `<div id="app">${appHtml}</div>`);
    fs.writeFileSync(file, out, 'utf8');

    const missing = route.must.filter((s) => !out.includes(s));
    if (missing.length) {
      console.error(`[prerender] ${route.url} 缺少预期内容：${missing.join(' / ')}`);
      failed++;
    }
    if (pageErrors.length) {
      console.warn(`[prerender] ${route.url} 页面错误：${pageErrors.slice(0, 3).join(' | ')}`);
    }
    console.log(`[prerender] ${route.url} → ${route.file}（#app ${(appHtml.length / 1024).toFixed(1)} KB，HTML ${(out.length / 1024).toFixed(1)} KB）`);
  }

  await context.close();
} finally {
  await browser.close();
  server.close();
}

if (failed) {
  console.error(`[prerender] 失败 ${failed} 项`);
  process.exit(1);
}
console.log('[prerender] 四个页面的静态正文已写回 HTML');
