/* 管理 › 运营：站点统计、到期与版本闸门、官网展示口径、公告。
   所有设置都走 PUT /admin/settings 的「单键写入」—— 一次只提交改动的那一项，
   避免整页表单回写把别的管理员刚改的值覆盖掉。 */
import { api, publicJson } from '../../core/api.js';
import { registerActions } from '../../core/actions.js';
import { icon, esc, toast, busy, statCell, switchRow, confirmDialog, loading } from '../../core/ui.js';
import { pageHead, card } from '../../core/layout.js';

const $ = (id) => document.getElementById(id);
const num = (v, d) => (v === undefined || v === null || v === '' ? d : v);

let MODULES = null;
let FEATURES = [];

/* ── 站点统计 ─────────────────────────────────────────────────────────── */
async function loadStats() {
  const box = $('admStats');
  if (!box) return;
  try {
    const j = await api('/stats');
    const d = j.data || {};
    box.innerHTML = [
      statCell('总用户数', d.totalUsers ?? '—'),
      statCell('活跃用户', d.activeUsers ?? '—'),
      statCell('密钥总数', d.totalKeys ?? '—'),
      statCell('有效密钥', d.activeKeys ?? '—'),
      statCell('24h 登录成功', d.loginsToday ?? '—', { cls: 'ok' }),
      statCell('24h 登录失败', d.failedLogins ?? '—', { cls: d.failedLogins ? 'bad' : '' }),
      statCell('功能使用总次数', d.totalUsage ?? '—'),
    ].join('');
  } catch (e) {
    box.innerHTML = statCell('站点统计', '读取失败：' + e.message, { cls: 'sm' });
  }
}

/* ── 设置读写 ─────────────────────────────────────────────────────────── */
async function saveSetting(payload, okMsg) {
  const j = await api('/admin/settings', 'PUT', payload);
  toast(j.message || okMsg || '已保存', 'ok');
  return j;
}

async function loadSettings() {
  try {
    const j = await api('/admin/settings');
    const d = j.data || {};
    if ($('annText')) $('annText').value = d.announcement || '';
    if ($('toolExp')) $('toolExp').value = d.tool_expire || '';
    if ($('minVer')) $('minVer').value = d.min_client_version || '';
    /* 缺键按默认值处理，与服务端 seed 一致：
       官网下载默认开、内测默认关、云端更新默认开。 */
    if ($('tgDlOpen')) $('tgDlOpen').classList.toggle('on', d.site_download_enabled !== '0');
    if ($('tgInternal')) $('tgInternal').classList.toggle('on', d.internal_stage === '1');
    if ($('tgCloudUpdate')) $('tgCloudUpdate').classList.toggle('on', d.cloud_update_enabled !== '0');
    /* 订阅（5.8）：缺键同样按关闭处理，避免 undefined 被当成「开」。 */
    if ($('tgSubEnforced')) $('tgSubEnforced').classList.toggle('on', d.subscription_enforced === '1');
    if ($('subTrialDays') && document.activeElement !== $('subTrialDays')) {
      $('subTrialDays').value = num(d.subscription_trial_days, '0');
    }
  } catch (e) {
    toast(e.message, 'err');
  }
}

/* ── 订阅运营态（只读）：沙箱开关从订阅统计取，取不到再退回设置键 ─────── */
async function loadSubOps() {
  const box = $('subSandbox');
  if (!box) return;
  let sandbox = null;
  let forced = null;
  try {
    const j = await api('/admin/subscription/stats');
    const d = j.data || {};
    const raw = num(d.sandbox ?? (d.payment && d.payment.sandbox) ?? d.paymentSandbox, null);
    if (raw !== null) sandbox = raw === true || raw === 1 || raw === '1' || raw === 'true';
    forced = num(d.subscriptionEnforced ?? d.enforced ?? d.subscription_enforced, null);
  } catch (e) { /* 订阅统计还没上线时静默退回设置读取，不打扰运营页 */ }
  if (sandbox === null) {
    try {
      const j = await api('/admin/settings');
      const d = j.data || {};
      const raw = num(d.payment_sandbox ?? d.subscription_sandbox, null);
      if (raw !== null) sandbox = raw === true || raw === 1 || raw === '1' || raw === 'true';
    } catch (e) { /* 忽略 */ }
  }
  if (forced !== null && $('tgSubEnforced')) {
    const on = forced === true || forced === 1 || forced === '1' || forced === 'true';
    $('tgSubEnforced').classList.toggle('on', on);
    $('tgSubEnforced').setAttribute('aria-checked', on ? 'true' : 'false');
  }
  const sandboxText = sandbox === null ? '未知' : (sandbox ? '沙箱模式' : '生产支付');
  const sandboxKind = sandbox === null ? '' : (sandbox ? 'warn' : 'ok');
  const sandboxHint = sandbox === null
    ? '订阅统计接口尚未提供该字段，暂时无法确认支付通道。'
    : (sandbox
      ? '当前支付走沙箱：下单不产生真实扣款，仅供联调。上线前必须在服务端 config 关闭 sandbox。'
      : '当前支付为生产通道：下单会跳转真实支付地址，请谨慎操作。');
  box.innerHTML = `<div class="set-row"><div style="flex:1;min-width:0">` +
      `<div class="t">支付沙箱 <span class="badge ${sandboxKind}" style="margin-left:6px">${esc(sandboxText)}</span></div>` +
      `<div class="d">${esc(sandboxHint)}</div></div>` +
      `<span class="badge outline">只读</span></div>`;
}


/* ── 视图 ─────────────────────────────────────────────────────────────── */
export default {
  label: '运营',
  group: '管理',
  rank: 2,
  async render({ el }) {
    el.innerHTML =
      pageHead({
        title: '运营',
        sub: '站点统计、到期与版本闸门、官网展示与公告。改动即时生效，不需要重新部署。',
        actions: `<button class="btn sm ghost" data-act="ops.reload">${icon('refresh', 13)}刷新</button>`,
      }) +
      `<div class="stats" id="admStats">${statCell('站点统计', '加载中…', { cls: 'sm' })}</div>` +

      `<div class="split even mt-16">` +
        `<div>${card({
          title: '到期与版本闸门',
          desc: '整包到期时间与客户端版本底线（与收费无关，付费体系已于 2026-10-20 下线）。',
          body:
            `<div class="field mt-12"><label for="toolExp">工具到期时间</label>` +
              `<div class="row nowrap"><input class="input" id="toolExp" type="date" style="max-width:190px">` +
                `<button class="btn" data-act="ops.saveExpire">保存</button>` +
                `<button class="btn ghost" data-act="ops.clearExpire">清除</button></div>` +
              `<div class="hint">留空 = 永不过期；到期后所有客户端被拦截。</div></div>` +
            `<div class="field"><label for="minVer">客户端版本底线</label>` +
              `<div class="row nowrap"><input class="input mono" id="minVer" placeholder="如 1.1.4.0" style="max-width:190px">` +
                `<button class="btn" data-act="ops.saveMinVer">保存</button>` +
                `<button class="btn ghost" data-act="ops.clearMinVer">关闭闸门</button></div>` +
              `<div class="hint">按 User-Agent 识别版本；低于底线的客户端所有业务请求返回 426。留空 = 不限制。</div></div>` +
              `</div>`,
        })}</div>` +

        `<div>${card({
          title: '官网展示',
          desc: '决定官网首页的对外口径。官网实时读取该设置，切换后刷新页面即生效。',
          body:
            `<div class="label">对外口径</div>` +
            `<div class="hint" style="margin-top:8px">全部功能免费（无会员、无卡密、无次数限制）。` +
            `阶段选择已随付费体系于 2026-10-20 下线，官网固定显示「免费使用」。</div>` +
            `<div class="hr"></div>` +
            switchRow('官网下载', '只关官网：收起下载区、首屏下载按钮与版本号', true, 'ops.toggle', 'data-key="site_download_enabled" id="tgDlOpen"') +
            switchRow('内测阶段', '全站总闸：官网<b>和</b>控制台一起收起下载入口，<span class="mono">/assets</span> 直链返回 403。开启后「官网下载」不再起作用。', false, 'ops.toggle', 'data-key="internal_stage" id="tgInternal"') +
            switchRow('云端更新', '客户端自更新通道。关闭后只停自更新，不影响手动下载，与「内测阶段」正交。', true, 'ops.toggle', 'data-key="cloud_update_enabled" id="tgCloudUpdate"'),
        })}</div>` +
      `</div>` +

      `<div class="mt-16">${card({
        title: '订阅开关',
        desc: '订阅制全站闸门。紧急情况把「强制订阅」关掉即可立即全放行，无需发版。',
        body:
          switchRow('强制订阅', '开启后未订阅/已过期账号只能登录与浏览，设备与工具动作全部锁定；关闭 = 紧急回滚，全员放行。', false, 'ops.toggle', 'data-key="subscription_enforced" id="tgSubEnforced"') +
          `<div class="field mt-12"><label for="subTrialDays">新用户试用天数</label>` +
            `<div class="row nowrap"><input class="input narrow" id="subTrialDays" type="number" min="0" max="365" value="7">` +
              `<button class="btn" data-act="ops.saveTrialDays">保存</button></div>` +
            `<div class="hint">0 = 不自动赠送。试用改为用户自行在订阅页「领取」（每账号一次），这里只控制天数与资格口径。</div></div>` +
          `<div class="hr"></div><div id="subSandbox"></div>`,
      })}</div>` +

      `<div class="mt-16">${card({
        title: '公告设置',
        desc: '发布后显示在所有用户控制台概览顶部；清空内容并保存即撤销公告。',
        body:
          `<textarea class="textarea" id="annText" maxlength="1000" style="min-height:90px" placeholder="公告内容（留空 = 撤销公告）"></textarea>` +
          `<button class="btn pri mt-8" id="annSaveBtn" data-act="ops.saveAnn">发布公告</button>`,
      })}</div>`;

    loadStats();
    loadSettings();
    loadSubOps();
  },
};

/* ── 动作 ─────────────────────────────────────────────────────────────── */
registerActions({
  'ops.reload': () => { loadStats(); loadSettings(); loadSubOps(); },

  'ops.toggle': async (b) => {
    const key = b.dataset.key;
    const on = !b.classList.contains('on');
    b.classList.toggle('on', on);
    b.setAttribute('aria-checked', on ? 'true' : 'false');
    try {
      await saveSetting({ [key]: on ? '1' : '0' }, '已保存');
    } catch (e) {
      b.classList.toggle('on', !on);
      toast(e.message, 'err');
    }
  },

  'ops.saveExpire': async (btn) => {
    busy(btn, true, '保存中…');
    try {
      await saveSetting({ tool_expire: $('toolExp').value || '' });
    } catch (e) { toast(e.message, 'err'); }
    finally { busy(btn, false, '保存'); }
  },
  'ops.clearExpire': async () => {
    try {
      await saveSetting({ tool_expire: '' }, '已设为永不过期');
      if ($('toolExp')) $('toolExp').value = '';
    } catch (e) { toast(e.message, 'err'); }
  },
  'ops.saveMinVer': async (btn) => {
    const v = String($('minVer').value || '').trim();
    if (v && !/^\d+(\.\d+)*$/.test(v)) return toast('版本号格式不正确（如 1.1.4.0）', 'err');
    busy(btn, true, '保存中…');
    try { await saveSetting({ min_client_version: v }, v ? '版本底线已保存：' + v : '版本闸门已关闭'); }
    catch (e) { toast(e.message, 'err'); }
    finally { busy(btn, false, '保存'); }
  },
  'ops.clearMinVer': async () => {
    try {
      await saveSetting({ min_client_version: '' }, '版本闸门已关闭');
      if ($('minVer')) $('minVer').value = '';
    } catch (e) { toast(e.message, 'err'); }
  },
  'ops.saveAnn': async (btn) => {
    busy(btn, true, '保存中…');
    try {
      await saveSetting({ announcement: $('annText').value }, '公告已更新');
    } catch (e) { toast(e.message, 'err'); }
    finally { busy(btn, false, '发布公告'); }
  },

  'ops.saveTrialDays': async (btn) => {
    const raw = String($('subTrialDays') ? $('subTrialDays').value : '').trim();
    const n = Number(raw);
    if (!Number.isInteger(n) || n < 0 || n > 365) return toast('试用天数需为 0-365 的整数', 'err');
    busy(btn, true, '保存中…');
    try {
      await saveSetting({ subscription_trial_days: String(n) }, n ? '试用天数已设为 ' + n + ' 天' : '已关闭新用户试用');
    } catch (e) { toast(e.message, 'err'); }
    finally { busy(btn, false, '保存'); }
  },
});
