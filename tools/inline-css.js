/**
 * 官网静态站「内联首屏 CSS」（2026-12-31）
 * 目的：国内到 Cloudflare 边缘的 HTML 首包 TTFB 较高（1.5s+），页面还得再等一次
 *      渲染阻塞 CSS 请求（边缘 HIT 也要 0.5s+）。把 Next 生成的样式表直接内联进 HTML，
 *      浏览器拿到 HTML 就能首屏绘制，少一个关键往返。
 * 用法：在 `next build && node tools/hash-assets.js` 之后运行（已写进 website/package.json 的 build）。
 */
'use strict';
const fs = require('fs');
const path = require('path');

const OUT = path.join(__dirname, '..', '_archive', 'website', 'out');
const LINK_RE = /<link\b[^>]*\brel="stylesheet"[^>]*>/gi;
const HREF_RE = /href="([^"]+\.css[^"]*)"/i;

function walkHtml(dir, acc) {
  for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, ent.name);
    if (ent.isDirectory()) walkHtml(p, acc);
    else if (ent.name.endsWith('.html')) acc.push(p);
  }
  return acc;
}

let htmlCount = 0, inlinedCount = 0, skipped = 0;
for (const file of walkHtml(OUT, [])) {
  let html = fs.readFileSync(file, 'utf8');
  let changed = false;
  html = html.replace(LINK_RE, (tag) => {
    const m = tag.match(HREF_RE);
    if (!m) return tag;
    const href = m[1].split('?')[0];
    if (!href.startsWith('/')) return tag;
    const cssPath = path.join(OUT, href.replace(/^\/+/, ''));
    if (!fs.existsSync(cssPath)) { skipped++; return tag; }
    let css = fs.readFileSync(cssPath, 'utf8').replace(/<\/style/gi, '<\\/style');
    changed = true;
    inlinedCount++;
    return `<style data-inlined-css="${href}">${css}</style>`;
  });
  if (changed) {
    fs.writeFileSync(file, html, 'utf8');
    htmlCount++;
  }
}
console.log(`内联 CSS 完成：改写 ${htmlCount} 个 HTML，内联 ${inlinedCount} 处样式表` + (skipped ? `，跳过 ${skipped} 处（文件不存在）` : ''));
