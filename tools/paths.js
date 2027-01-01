/**
 * 运维 / 自检脚本共用的仓库路径解析。
 *
 * 2026-10-22 起 server/ 与 website/ 归档到 _archive/ 下，但线上部署目录仍可能
 * 保留 server/ 这个布局。这里一律「先新位置、再归档位置」，两边都能跑。
 */
const fs = require('fs');
const path = require('path');

const ROOT = path.join(__dirname, '..');

function firstExisting(rels, label) {
  for (const rel of rels) {
    const dir = path.join(ROOT, rel);
    if (fs.existsSync(dir)) return dir;
  }
  console.error(`找不到 ${label}（已试过：\n  ${rels.map(r => path.join(ROOT, r)).join('\n  ')}）`);
  process.exit(2);
}

function serverDir() {
  return firstExisting(['server', path.join('_archive', 'server')], 'server 目录');
}

function websiteDir() {
  return firstExisting(['website', path.join('_archive', 'website')], 'website 目录');
}

function serverFile(name) {
  return path.join(serverDir(), name);
}

module.exports = { ROOT, serverDir, websiteDir, serverFile, firstExisting };
