/* ============================================================================
   app.js —— 导航与交互
   ========================================================================== */
const NAV = [
  { group: '工作台', items: [
    { key: 'Workbench',      title: '概览',         icon: 'gauge' },
  ]},
  { group: '刷写', items: [
    { key: 'EdlFlash',       title: 'Qualcomm EDL', icon: 'chip' },
    { key: 'FastbootFlash',  title: 'Fastboot',     icon: 'bolt' },
    { key: 'MtkFlash',       title: 'MTK',          icon: 'cpu' },
    { key: 'Payload',        title: 'Payload',      icon: 'package' },
    { key: 'OnePlusFlash',   title: '欧加线刷',     icon: 'phone' },
    { key: 'XiaomiFastboot', title: '小米线刷',     icon: 'tablet' },
    { key: 'BatchFlash',     title: '批量刷机',     icon: 'layers' },
  ]},
  { group: '设备', items: [
    { key: 'DeviceHome',     title: '设备主页',     icon: 'home' },
    { key: 'AndroidTools',   title: '安卓工具',     icon: 'wrench' },
    { key: 'Y700Root',       title: '一键 Root',    icon: 'shield', badge: '65' },
    { key: 'Y700Download',   title: '固件下载',     icon: 'download' },
    { key: 'ScreenMirror',   title: '投屏',         icon: 'monitor' },
    { key: 'AppManager',     title: '应用管理',     icon: 'grid' },
    { key: 'FileTransfer',   title: '文件传输',     icon: 'folder' },
  ]},
  { group: '工具', items: [
    { key: 'CommandConsole', title: '命令行',       icon: 'terminal' },
    { key: 'Shortcuts',      title: '快捷指令',     icon: 'command' },
  ]},
  { group: '系统', items: [
    { key: 'Settings',       title: '设置',         icon: 'settings' },
    { key: 'About',          title: '关于',         icon: 'info' },
  ]},
];

const QUICK = [
  { key: 'EdlFlash',      icon: 'chip',     name: 'EDL 刷写',  sub: '9008 直连' },
  { key: 'FastbootFlash', icon: 'bolt',     name: 'Fastboot',  sub: '线刷' },
  { key: 'Y700Root',      icon: 'shield',   name: '一键 Root', sub: 'Y700' },
  { key: 'Y700Download',  icon: 'download', name: '固件下载',  sub: '离线' },
];

const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => [...r.querySelectorAll(s)];

const TITLES = {};
NAV.forEach(g => g.items.forEach(i => { TITLES[i.key] = { title: i.title, group: g.group }; }));

/* ── 构建导航 ── */
function buildRail() {
  $('#rail').innerHTML = NAV.map(g => `
    <div class="rail__group">
      <div class="rail__label">${g.group}</div>
      ${g.items.map(i => `
        <div class="navitem${i.key === 'Workbench' ? ' is-on' : ''}" data-go="${i.key}">
          ${icon(i.icon)}
          <span class="ellip">${i.title}</span>
          ${i.badge ? `<span class="navitem__badge">${i.badge}</span>` : ''}
        </div>`).join('')}
    </div>`).join('');
}

function buildQuick() {
  $('#quickGrid').innerHTML = QUICK.map(q => `
    <div class="quick" data-go="${q.key}">
      <span class="quick__icon">${icon(q.icon)}</span>
      <div class="quick__text">
        <div class="quick__name">${q.name}</div>
        <div class="quick__sub">${q.sub}</div>
      </div>
    </div>`).join('');
}

/* ── 图标注入 ──
   🔴 全部走 setIcon()：直接 $('#x').innerHTML 在元素缺失时会抛 TypeError，
      整个脚本停在原地 —— 导航的 applyQuery() 永远执行不到，截图就停在默认页
      （这个坑踩过一次）。 */
function setIcon(sel, name, text) {
  const el = $(sel);
  if (!el) return;
  el.innerHTML = (name ? icon(name) : '') + (text || '');
}

function mountIcons() {
  setIcon('#brandMark', 'mark');
  setIcon('#aboutMark', 'mark');
  setIcon('#themeBtn', 'sun');
  setIcon('#bellBtn', 'bell');
  setIcon('#winMin', 'minus');
  setIcon('#winMax', 'square');
  setIcon('#winClose', 'x');
  setIcon('#devHeroIcon', 'phone');
  setIcon('#noticeIcon', 'warn');
  setIcon('#cmdEmptyIcon', 'terminal');

  setIcon('#cbAutoScan', 'check');
  setIcon('#cbSelectAll', 'check');
  setIcon('#s1', 'check');
  setIcon('#s2', 'check');

  setIcon('#refreshBtn', 'refresh', '刷新');
  setIcon('#scanBtn', 'search', '扫描设备');
  setIcon('#connectBtn', 'plug', '查找分区');
  setIcon('#xmlFlashBtn', 'file', 'XML 刷写');
  setIcon('#edlAdvBtn', 'chevronD', '高级功能');
  setIcon('#saveBtn', 'save', '保存');
  setIcon('#reverifyBtn', 'refresh', '重新校验');

  ['#ci1','#ci2','#ci3','#ci4'].forEach(id => setIcon(id, 'check'));
  ['#fw1','#fw2','#fw3','#fw4','#fw5','#fw6','#fw7','#fw8'].forEach(id => setIcon(id, 'file'));
  setIcon('#fwEmptyIcon', 'package');

  $$('.check').forEach(el => {
    const b = el.querySelector('.check__box');
    if (b && !b.innerHTML.trim()) b.innerHTML = icon('check');
  });
}

/* ── 导航 ── */
function go(key) {
  if (!TITLES[key]) return;
  $$('.screen').forEach(s => s.classList.toggle('is-on', s.dataset.key === key));
  $$('.navitem').forEach(n => n.classList.toggle('is-on', n.dataset.go === key));
  document.body.dataset.screen = key;
  $('#crumbGroup').textContent = TITLES[key].group;
  $('#crumbCur').textContent = TITLES[key].title;
  const pb = $('.screen.is-on .pagebody');
  if (pb) pb.scrollTop = 0;
}

function toggleTheme() {
  const cur = document.documentElement.dataset.theme;
  const next = cur === 'dark' ? 'light' : 'dark';
  document.documentElement.dataset.theme = next;
  setIcon('#themeBtn', next === 'dark' ? 'sun' : 'moon');
}

/* ── 绑定 ── */
function bind() {
  document.addEventListener('click', e => {
    const g = e.target.closest('[data-go]');
    if (g && g.dataset.go) { go(g.dataset.go); return; }
    if (e.target.closest('#themeBtn')) { toggleTheme(); return; }

    const sw = e.target.closest('.switch');
    if (sw) { sw.classList.toggle('is-on'); return; }
    const ck = e.target.closest('.check');
    if (ck) { ck.classList.toggle('is-on'); return; }
    const seg = e.target.closest('.segmented__item');
    if (seg) {
      [...seg.parentElement.children].forEach(c => c.classList.remove('is-on'));
      seg.classList.add('is-on'); return;
    }
    const pre = e.target.closest('.preset');
    if (pre) {
      [...pre.parentElement.children].forEach(c => c.classList.remove('is-on'));
      pre.classList.add('is-on'); return;
    }
  });

  document.addEventListener('keydown', e => {
    if (e.key === 'Escape') go('Workbench');
  });
}

/* ── 截图参数：?screen=<key>&theme=<dark|light>&static=1 ── */
function applyQuery() {
  const q = new URLSearchParams(location.search);
  if (q.get('theme')) {
    document.documentElement.dataset.theme = q.get('theme');
    setIcon('#themeBtn', q.get('theme') === 'dark' ? 'sun' : 'moon');
  }
  if (q.get('static') === '1') document.body.classList.add('is-static');
  if (q.get('screen')) go(q.get('screen'));
}

buildRail();
buildQuick();
mountIcons();
bind();
applyQuery();
