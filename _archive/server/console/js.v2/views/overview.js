/* 概览：公告 + 账号摘要 + 最近使用 + 客户端下载 + 个性签名。 */
import { api, publicJson } from '../core/api.js';
import { state, setMe, ROLE_LABEL } from '../core/state.js';
import { registerActions } from '../core/actions.js';
import { icon, esc, fmtDate, toast, statCell, empty, busy } from '../core/ui.js';
import { pageHead, card, stats } from '../core/layout.js';

const $ = (id) => document.getElementById(id);
let annText = '';

/* 2026-11-17 用户要求：控制台下载入口与官网统一——不再直链 .exe/.7z，
   全部指向 QQ 群【Kun awa Client qwq】（群文件即最新安装包）。
   与官网 _archive/website/src/lib/data.ts 的 QQ_GROUP_URL 保持一致。 */
const QQ_GROUP_URL = 'https://qun.qq.com/universal-share/share?ac=1&authKey=jxLMeVhuhf6AgmaNQRkXj8dS%2BJNqqjP4XQFIupUhIMYQ4ahE1gxV4lkBuusp1fPN&busi_data=eyJncm91cENvZGUiOiIxMTMxMjA4MDQwIiwidG9rZW4iOiJwZ1dUWmh3WVphT1U1MmNGSElUbXNTRVMrMTV6OTdFREgrUk5Ub3U0elBDTFhxOStrSlVQYTR6OG5XUjUwZFVXIiwidWluIjoiMTQ5NzI1NTc5OSJ9&data=tSM1aKaM9O-dAn_iGh8SqOIeltMPAiJR6PljbqJznlIrmlguX7F8YKsqf6IMY5tQ2HcyLYN9YoROwUJVt3SuBQ&svctype=4&tempid=h5_group_info';

async function loadAnnouncement() {
  const box = $('annBar');
  if (!box) return;
  try {
    const j = await api('/announcement');
    const txt = String((j.data && j.data.content) || '').trim();
    annText = txt;
    if (!txt) { box.innerHTML = ''; return; }
    if (localStorage.getItem('annDismissed') === txt) { box.innerHTML = ''; return; }
    box.innerHTML = `<div class="callout" style="margin-bottom:14px">` +
      `<span style="color:var(--accent);flex:0 0 auto">${icon('zap', 16)}</span>` +
      `<div style="flex:1;min-width:0"><b>公告</b>` +
      `<div style="white-space:pre-wrap;margin-top:3px">${esc(txt)}</div></div>` +
      `<button class="btn sm ghost" data-act="ov.dismissAnn">知道了</button></div>`;
  } catch (e) {
    box.innerHTML = '';
  }
}

async function loadDownload() {
  const box = $('dlCard');
  if (!box) return;
  const site = await publicJson('/api/site/info');
  /* 内测阶段 / 官网下载关闭：整张卡收起，连版本号一起 —— 不留半个空壳。 */
  if (site && site.success && site.data && site.data.downloadEnabled === false) {
    box.hidden = true;
    return;
  }
  const j = await publicJson('/api/app/version');
  if (!j || !j.success || !j.data) { box.hidden = true; return; }
  const d = j.data;
  const meta = [d.sizeText, d.buildDate ? '发布于 ' + d.buildDate : ''].filter(Boolean).join(' · ') || '发布时间以服务器为准';
  /* 安装包只在 QQ 群文件区分发（与官网同口径）：不再展示 .exe / .7z 直链，
     版本号留下来，证明「群里现在的就是最新版」。内测/官网关闭时整卡收起（同上）。 */
  box.hidden = false;
  box.innerHTML = card({
    title: '下载客户端',
    desc: 'QQ 群【Kun awa Client qwq】文件区即最新安装包',
    body:
      `<div class="row" style="align-items:flex-start;gap:14px">` +
        `<div style="flex:1;min-width:150px">` +
          `<div style="font:600 17px/1.2 var(--mono)">v${esc(d.version || '-')}</div>` +
          `<div class="hint" style="margin-top:5px">${esc(meta)}</div>` +
        `</div>` +
        `<div class="row" style="gap:6px">` +
          `<a class="btn pri" href="${QQ_GROUP_URL}" target="_blank" rel="noopener">加入 QQ 群获取</a>` +
        `</div>` +
      `</div>` +
      (d.changelog
        ? `<details style="margin-top:12px"><summary class="small muted" style="cursor:pointer">更新说明</summary>` +
          `<pre class="code-block" style="margin-top:8px">${esc(d.changelog)}</pre></details>`
        : ''),
  });
}

async function loadData() {
  const statBox = $('ovStats');
  const logBox = $('ovLogs');
  if (!statBox || !logBox) return;
  try {
    const [p, k, l, sub] = await Promise.all([
      api('/profile'),
      api('/user/keys'),
      api('/usage/logs?limit=8'),
      /* 订阅读数：服务端未上线 / 接口不可用时返回 null，整块静默跳过，绝不打扰概览。 */
      api('/subscription/me').catch(() => null),
    ]);
    setMe(p.data);
    const u = p.data || {};
    const keys = k.data || [];
    const active = keys.filter((x) => x.status === 'active').length;
    const ent = sub && sub.success ? (sub.data || {}) : null;
    const s = (ent && ent.subscription) || {};
    const licensed = !!(ent && ent.licensed);
    const daysLeft = Number(s.daysLeft);
    const expiringSoon = licensed && Number.isFinite(daysLeft) && daysLeft >= 0 && daysLeft <= 7;

    statBox.innerHTML = [
      statCell('用户 ID', '#' + (u.id || '-'), { cls: 'mono' }),
      statCell('角色', ROLE_LABEL[u.role] || '普通用户', { cls: 'sm' }),
      statCell('密钥总数', keys.length),
      statCell('有效密钥', active, { cls: active ? 'ok' : '' }),
      statCell('注册时间', fmtDate(u.created_at), { cls: 'sm' }),
    ].join('') + (ent ? [
      statCell('有效订阅', licensed ? (ent.isStaff ? '免订阅' : '是') : '否', { cls: licensed ? 'ok' : 'sm' }),
      statCell('7 天内到期', expiringSoon ? '是' : '否', { cls: expiringSoon ? 'bad' : 'sm' }),
    ].join('') : '');

    if ($('sigInput') && document.activeElement !== $('sigInput')) {
      $('sigInput').value = u.signature || '';
    }

    /* /usage/logs 返回的是 { logs, total }，不是数组 —— 老控制台在这里把对象当数组用过，
       结果「最近使用」永远空着。这里显式取 .logs。 */
    const logs = (l.data && l.data.logs) || [];
    logBox.innerHTML = logs.length
      ? `<div class="tbl-wrap"><table class="tbl compact"><thead><tr>` +
          `<th style="width:150px">时间</th><th style="width:180px">功能</th><th>详情</th></tr></thead><tbody>` +
          logs.map((x) => `<tr>` +
            `<td class="muted nowrap">${esc(fmtDate(x.created_at))}</td>` +
            `<td>${esc(x.feature || '—')}</td>` +
            `<td class="dim break">${esc(x.detail || '—')}</td>` +
          `</tr>`).join('') +
        `</tbody></table></div>`
      : empty('暂无使用记录', '客户端执行刷写、备份等操作后，这里会出现流水。', 'activity');
  } catch (e) {
    logBox.innerHTML = empty('加载失败', e.message, 'alert');
    toast(e.message, 'err');
  }
}

export default {
  label: '概览',
  group: '工作台',
  rank: 0,
  async render({ el }) {
    el.innerHTML =
      pageHead({
        title: '概览',
        sub: '账号、密钥与最近使用记录一屏看完。',
        actions: `<button class="btn sm" data-act="ov.refresh">${icon('refresh', 13)}刷新</button>`,
      }) +
      `<div id="annBar"></div>` +
      `<div class="stats" id="ovStats">${statCell('用户 ID', '…')}${statCell('角色', '…')}${statCell('密钥总数', '…')}${statCell('有效密钥', '…')}${statCell('注册时间', '…')}</div>` +
      `<div class="split mt-16">` +
        `<div>${card({
          title: '最近使用记录',
          desc: '客户端最近 8 条功能调用流水。',
          flush: true,
          body: `<div id="ovLogs">${empty('加载中…')}</div>`,
        })}</div>` +
        `<div>` +
          `<div id="dlCard" hidden></div>` +
          card({
            title: '个性签名',
            desc: '展示在控制台与客户端账号信息里，最多 100 字。',
            body:
              `<div class="row nowrap" style="align-items:flex-start">` +
                `<input class="input" id="sigInput" maxlength="100" placeholder="写点什么介绍自己…">` +
                `<button class="btn" data-act="ov.saveSig" style="flex:0 0 auto">保存</button>` +
              `</div>`,
          }) +
        `</div>` +
      `</div>`;

    loadAnnouncement();
    loadDownload();
    loadData();
  },
};

registerActions({
  'ov.refresh': () => { loadAnnouncement(); loadDownload(); loadData(); },
  'ov.dismissAnn': () => {
    const box = $('annBar');
    try { localStorage.setItem('annDismissed', annText); } catch (e) { }
    if (box) box.innerHTML = '';
  },
  'ov.saveSig': async (btn) => {
    const v = $('sigInput').value.trim();
    if (v.length > 100) return toast('签名最多 100 字', 'err');
    busy(btn, true, '保存中…');
    try {
      await api('/user/signature', 'PUT', { signature: v });
      if (state.me) state.me.signature = v;
      toast('签名已保存', 'ok');
    } catch (e) {
      toast(e.message, 'err');
    } finally {
      busy(btn, false, '保存');
    }
  },
});
