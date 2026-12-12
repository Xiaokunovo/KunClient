// 校验 next 静态导出产物是否包含重写后的内容与正确链接
const fs = require('fs');
const path = require('path');

const OUT = path.join(__dirname, '..', '_archive', 'website', 'out');
const html = fs.readFileSync(path.join(OUT, 'index.html'), 'utf8');

// 2026-10-03 官网重写后同步：下面两句标题被改写（去模板腔），护栏要跟着改，
// 否则就是「预期内的失败」—— 护栏的意义是拦**意外**丢失，不是拦有意改动。
// 2026-10-10 整站重做（3D）：同口径再同步 3 条，并把新增的 3D 结构纳入护栏。
//   ① 界面一览区标题  '工具界面一览' → '深色专业界面'（区块还在，只是换了说法）
//   ② 首屏背景层      'hero-grid'（CSS 网格视差） → 'hero-canvas'（Canvas 粒子星座）
//   ③ 能力速览        'hero-chips'（静态 chip 行） → 'orbit-item'（3D 圆环公转）
//   ④ 新增：'deck-panel'（首屏 3D 分层甲板）、'orbit-ring'（能力圆环容器）
//      —— 这两个是本次 3D 的主结构，丢了就等于 3D 整块没了，必须有人看着。
// 2026-10-10 二轮（跨页 3D + 人员）：再纳 4 条 ——
//   ⑤ 'scene-bridge' —— 区块接缝带，是「首页 3D 连成一条路径」的唯一结构，
//      它一没，三处场景就又退回各画各的。
//   ⑥ 'legal-scene'  —— 法务页背景场景，跨页视觉贯穿的载体。
//   ⑦ 'page-enter' / 'page-leave' —— 跨页转场的两个 body 类名，
//      只存在于 CSS 里；这两个类丢了转场就成了「白等 340ms 再硬切」，比不做还糟。
//   ⑧ 鸣谢/反馈人员：'清辞'、'反馈人员'、'河南省省长-青墨'。
//      人名容易在重构数据数组时被整段覆盖掉，而这属于用户点名的内容。
// 2026-10-12 C++/Qt6 原生单文件上线后同步：
//   ⑨ '.NET 10 桌面运行时' → '无需安装，原生单文件'
//      （2.0.0 起客户端不再依赖 .NET 运行时，旧断言与事实相悖必须换掉；
//        顺带把「带版本号的下载文件名」纳入护栏——/assets/KunClient.exe
//       被 CF 缓存死，复用无版本号 URL 等于官网导回旧包）
// 2026-10-12 二轮（官网/控制台 IA 重做）：MTK 上线 + 能力面重排后同步 4 条 ——
//   ⑩ '三种刷机通道，一个窗口' → '三块模块，覆盖全部功能'
//   ⑪ '深色专业界面' → '两条芯片线，同一套界面'
//   ⑫ '无需安装，原生单文件' → '无需额外运行时'
//   ⑬ '高通 EDL 刷机工具' → '高通 / 联发科刷机工具'
// 2026-11-17 方向 A「仪器稿」全站换肤后同步（本次）：
//   ⑭ 首屏从「3D 作业台 + 网格地面」换成「仪器读数卡」：
//      'hero-floor' / 'deck' 已随 Deck.tsx、GridFloor.tsx 一起删除（用户明确要求），
//      护栏改为守新结构 'rig'（读数卡）、'gpt-t'（GPT 小表）、'proto-in'（协议条）；
//      'btn-primary' 换成仪器稿的四角色按钮 'btn solid' / 'btn acid'。
//   ⑮ 发布卡与页脚不再是深色块：'release' 仍在，但断言改成不再出现旧深色令牌。
//   ⑯ 下载入口 2026-11-17 已统一收口到 QQ 群：产物里**不允许**出现任何
//      /assets/KunClient*.exe|.7z 链接（见下方 MUST_NOT_HAVE 与单列检查段）。
//      —— 旧版这两条 MUST_HAVE 是历史遗留，与「QQ_GROUP_URL 是唯一下载落点」相冲突，
//         留着只会逼人改回直链，故删除。
const MUST_HAVE = [
  '把设备', '救回来',
  '十七个页面，收进一个窗口', '三块模块，覆盖全部功能',
  '四步走完一次刷机', '两条芯片线，同一套界面',
  '常见问题', '关于', '控制台', '无需额外运行时',
  '高通 / 联发科刷机工具', '下载安装',
  '能力全景', '刷写与擦除', '读取与备份', '专项与工具',
  'MTK BROM', '云端驱动', '命令行',
  // 2026-11-17 v7「与客户端一致」重写后的新结构：
  //   首屏 = 真实截图 + 协议条；界面一览 = 四张真实截图。
  //   仪器稿那一版（rig / gpt-t / CAPABILITIES / 黑框 / 酸性黄）已被用户否决并整体删除，
  //   下面的标记换成 v7 真正存在的东西 —— 尤其是**真实截图的引用**，
  //   这条最关键：它保证产物里不会又退回手绘 mockup 或干脆没图。
  'proto-in', 'caps-grid', 'mods',
  '/shots/device-home.png', '/shots/edl.png', '/shots/mtk.png',
  '/shots/tools.png', '/shots/settings.png',
  'hero-shot', 'win-body', 'shot-note',
  '清辞', '反馈人员', '河南省省长-青墨', '皓皓的小月',
  'h-section', 'faq-item', 'nav-ver',
  // 2026-12-12 刷机记录区块（只支持 Rust 客户端上报）：
  //   'rust-note' / 'rust-badge' 是这套区块的结构标记；
  //   'Rust 客户端限定' 是官网的对��口径 —— 少了它，用户会以为「记录丢了」。
  //   （控制台那边用的是「仅 Rust 客户端上报」，由 check-console.js 另行把关。）
  'rust-note', 'rust-badge', 'Rust 客户端限定',
];

// ⚠️ 下面三项**只存在于 CSS / 别的 HTML 里**，不能塞进 MUST_HAVE 查 index.html：
//   · 'legal-top'/'legal-body' 只在三个法务页的 HTML 里（首页没有它们）
//   · 'page-enter'/'page-leave' 是运行时挂到 <body> 的类名，只在 CSS 里
//   2026-10-10 我先按同口径塞进 MUST_HAVE，结果三条全 MISS —— 那是**护栏写错了
//   检查位置**，不是产物真的丢了。护栏报错必须能一眼分清「产物坏了」还是「判据错了」，
//   所以分开成独立的检查段。
// 2026-12-11 Apple 风格重写：全站令牌改名（--accent → --blue / --ink / --paper），
// 判据跟着走 —— 守卫的意义是拦「意外丢失」，不是拦有意的设计系统更换。
const MUST_HAVE_IN_CSS = ['page-enter', 'page-leave', '--blue', '--ink'];
const MUST_HAVE_IN_LEGAL = ['legal-top', 'legal-body'];
// 旧强调色回归护栏（**在构建产物里查，不是只查源码**）：
//   v1 蓝  #2D7AF0 / #0067c0 / #2f8bff
//   v2 墨绿 #0f6b4f / #1e8f63 / #2e9e73 / #45b183 / #6fcfa4 / #8fdcb9
//   v2 成功绿 #16a34a
//   v6 品牌蓝 #0071e3 / #0060c0 / 深色区 #0a0c10 / #12151a / #191d24 / #262b33
//   v6 发丝线 #e2e5ea、浅灰底 #f4f5f7 / #eceef2
// 换色是整站级的，漏一处就会在某个角落里留一块旧色补丁 —— 只靠肉眼翻页面必漏。
//
// 🔴 2026-12-11 Apple 风格重写：**#0071e3 / #0060c0 从黑名单里移除**，
//    它们现在是本版的设计基准色（apple.com 的强调蓝），留着会永远误报。
//    同时新增本次禁止回归的旧令牌（v7「与客户端一致」那套蓝黑灰）。
const OLD_ACCENTS = ['#2D7AF0', '#0067c0', '#0067C0', '#2f8bff', '#2F8BFF', '#7ab8f3', '#7AB8F3',
  '#0f6b4f', '#1e8f63', '#2e9e73', '#45b183', '#6fcfa4', '#8fdcb9', '#16a34a',
  '#eef6ff', '#0a0c10', '#12151a', '#191d24', '#262b33',
  '#e2e5ea', '#f4f5f7', '#eceef2', '#4d9fff', '#3fbf9a'];
// Apple 重写里同样被整批替换的 v7 令牌：旧灰阶与旧强调色
const OLD_V7_TOKENS = ['#0f172a', '#475467', '#667085', '#98a2b3', '#2563eb', '#1d4ed8',
  '#eff4ff', '#f6f7f9', '#e4e7ec', '#eef1f5', '#d0d5dd', '#f1f4f8', '#f8fafc',
  '#087443', '#b54708', '#b42318', '#ecfdf3', '#fffaeb', '#fef3f2'];
const MUST_NOT_HAVE = ['/user', '免费开源', '全机型', '通常已自带', 'LoginModal',
  'orbit-ring', 'scene-bridge', 'deck-panel',
  // 仪器稿那一版的标记（2026-11-17 已整体删除，回来就说明旧结构被带回来了）
  'hero-floor', 'class="deck"', 'dk-float', 'dotgrid', '--acid',
  // 2026-11-17 v7：btn-primary / eyebrow 是**新设计系统正在用的类**，
  // 它们曾在仪器稿被禁用（当时换成了 'btn solid'），v7 已恢复，故从禁用名单移除。
  // 这里改留一个真正该消失的 v4 旧类，守住「不再退回旧结构」的本意。
  'hero-deck', 'sec-soft-dark',
  'data-theme', 'backdrop-filter'].concat(OLD_ACCENTS);

let bad = 0;
console.log('--- 必须包含 ---');
for (const s of MUST_HAVE) {
  const ok = html.includes(s);
  if (!ok) bad++;
  console.log((ok ? 'OK   ' : 'MISS ') + s);
}
console.log('--- 必须不存在 ---');
for (const s of MUST_NOT_HAVE) {
  const found = html.includes(s);
  if (found) bad++;
  console.log((found ? 'BAD  ' : 'OK   ') + s);
}

// 检查 css/chunk 文件
const css = fs.readdirSync(path.join(OUT, '_next/static/chunks')).filter((f) => f.endsWith('.css'));
console.log('--- css chunks ---', css.join(', '));
const cssText = css.map((f) => fs.readFileSync(path.join(OUT, '_next/static/chunks', f), 'utf8')).join('\n');
// 🔴 圆角：2026-12-11 Apple 风格重写后**改为 5 档令牌制**
//    980px 胶囊（按钮）/ 28px 卡片 / 18px 中等块 / 12px 小控件 / 8px 微件，
//    外加 50%（指示灯）与 6px（logo 图标的图片容器）。
//    v7 的「只用 4 / 8 两档」是配合桌面客户端 ThemeManager 的约束；
//    本版官网不再跟客户端主题绑定（用户明确要求按 apple.com 做），判据随之放开，
//    但仍然禁止**裸写像素** —— 必须走 var(--r-*)，改一档是改一个变量的事。
console.log('css 含 --blue #0071e3: ' + /--blue:\s*#0071e3/.test(cssText));
console.log('css 含 --paper-2 #f5f5f7: ' + /--paper-2:\s*#f5f5f7/.test(cssText));
console.log('css 含 .dl: ' + cssText.includes('.dl'));
{
  const radii = [...cssText.matchAll(/border-radius:\s*([^;}]+)/g)].map((m) => m[1].trim());
  // 允许：令牌变量（含多值写法，如 "var(--r-xl) var(--r-xl) 0 0"）、50%、999px/980px/99px、0、6px。
  const ALLOW = /^(var\(--r-(pill|xl|lg|md|sm)\)(\s+var\(--r-(pill|xl|lg|md|sm)\))*( \/)?( \d+)?|var\(--r-(pill|xl|lg|md|sm)\)(\s+var\(--r-(pill|xl|lg|md|sm)\))*( 0){0,2}|50%|999px|980px|99px|0|6px)$/;
  const offenders = radii.filter((v) => !ALLOW.test(v));
  if (offenders.length) bad++;
  console.log((offenders.length ? 'BAD  ' : 'OK   ') + `圆角只用 var(--r-*) 五档 + 胶囊（违规 ${offenders.length}）`
    + (offenders.length ? ' ← ' + [...new Set(offenders)].slice(0, 6).join(' | ') : ''));
}

// 🔴 旧色回归护栏必须**查 CSS**：强调色是写在 CSS 里的，只查 HTML 等于没查
//    （HTML 里根本没有 hex）。大小写归一后再比，否则 #0F6B4F 会被漏掉。
console.log('--- css 旧色残留 ---');
const cssLower = cssText.toLowerCase();
for (const c of [...OLD_ACCENTS, ...OLD_V7_TOKENS]) {
  const found = cssLower.includes(c.toLowerCase());
  if (found) bad++;
  console.log((found ? 'BAD  ' : 'OK   ') + c);
}

// 只在 CSS 里存在的结构类（转场 / 仪器稿令牌）—— 检查位置与 MUST_HAVE 不同，
// 详见文件顶部 MUST_HAVE_IN_CSS 的注释。
console.log('--- css 专属结构类 ---');
for (const s of MUST_HAVE_IN_CSS) {
  const ok = cssText.includes(s);
  if (!ok) bad++;
  console.log((ok ? 'OK   ' : 'MISS ') + s);
}

// 三个法务页：必须有顶栏与正文容器
console.log('--- 法务页 ---');
for (const page of ['privacy', 'terms', 'disclaimer']) {
  const p = fs.readFileSync(path.join(OUT, page, 'index.html'), 'utf8');
  for (const s of MUST_HAVE_IN_LEGAL) {
    const ok = p.includes(s);
    if (!ok) bad++;
    console.log((ok ? 'OK   ' : 'MISS ') + page + ' ← ' + s);
  }
}

// 检查下载链接是否指向 assets
const m = html.match(/href="([^"]*assets[^"]*)"/g);
console.log('--- assets 链接 ---', m ? m.join(' | ') : '(无)');
console.log('console 链接: ' + (html.match(/href="[^"]*console[^"]*"/g) || []).join(' | '));

// 🔴 下载落点（2026-11-17 口径）：唯一的对外下载入口是 QQ 群，
//    产物里**任何** /assets/*.exe|.7z 链接都属于回归 —— 那正是 CF 缓存旧包的老坑。
//    （历史：2026-10-12 / 10-14 曾要求 exe 链接必须带版本号；11-17 起一律不许出现。）
console.log('--- 下载落点（QQ 群唯一） ---');
{
  const DL_CLOSED_LABEL = '内测中';
  const closed = html.includes(DL_CLOSED_LABEL);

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

  if (closed) {
    console.log('OK   关闭态：出现「内测中」说明');
    if (!html.includes('下载安装')) { bad++; console.log('MISS 关闭态仍应保留「下载安装」区块标题'); }
    else console.log('OK   关闭态仍保留「下载安装」区块');
  } else {
    if (!html.includes('三步开始使用')) { bad++; console.log('MISS 三步开始使用'); }
    else console.log('OK   三步开始使用');
  }
}

console.log(bad === 0 ? '\nALL CHECKS PASSED' : `\n${bad} CHECK(S) FAILED`);
process.exit(bad === 0 ? 0 : 1);