/* 订阅（用户页）：当前权益、套餐、下单、兑换码、试用、订单记录。
   接口口径见 docs/subscription-system.md 第 4.1 节：
     路径一律写 /api/subscription/...，由服务端内部重写到 /api/v2/...（见 core/api.js 顶部）。
   金额一律是「分」整数，展示时才 /100 —— 不要在页面里来回换算存值。 */
import { api } from '../core/api.js';
import { state } from '../core/state.js';
import { registerActions } from '../core/actions.js';
import {
  icon, esc, fmtDate, toast, busy, empty, loading,
  openModal,
} from '../core/ui.js';
import { pageHead, card } from '../core/layout.js';

const $ = (id) => document.getElementById(id);

/* ── 容错读取：服务端 camelCase / 数据库 snake_case 都能吃 ─────────────── */
const pick = (o, keys, dft) => {
  for (const k of keys) {
    if (o && o[k] !== undefined && o[k] !== null && o[k] !== '') return o[k];
  }
  return dft;
};
const asList = (v) => {
  if (Array.isArray(v)) return v;
  if (v && Array.isArray(v.items)) return v.items;
  if (v && Array.isArray(v.rows)) return v.rows;
  if (v && Array.isArray(v.list)) return v.list;
  return [];
};
/** 分 → ￥x（整数不带小数，其余保留两位）。 */
function fmtCents(cents) {
  const n = Number(cents);
  if (!Number.isFinite(n)) return '—';
  const yuan = n / 100;
  return '￥' + (Number.isInteger(yuan) ? String(yuan) : yuan.toFixed(2));
}
function fmtPriceInput(cents) {
  const n = Number(cents);
  if (!Number.isFinite(n)) return '';
  const yuan = n / 100;
  return Number.isInteger(yuan) ? String(yuan) : yuan.toFixed(2);
}
const planUnit = (days) => (days === 365 ? '年' : (days === 30 ? '月' : (days ? days + ' 天' : '')));
const planPriceField = (p) => pick(p, ['priceCents', 'price_cents', 'amountCents', 'amount_cents', 'price'], 0);
const planCodeOf = (p) => String(pick(p, ['code', 'planCode', 'plan_code'], ''));

const ORDER_STATUS = {
  pending: ['待支付', 'warn'],
  paid: ['已支付', 'ok'],
  closed: ['已关闭', ''],
  refunded: ['已退款', 'bad'],
};

let ME = null;      // /subscription/me 的 data（entitlement）
let PLANS = [];
let ORDERS = [];
let loadingMe = true;

/* ── 状态卡 ───────────────────────────────────────────────────────────── */
function subView() {
  const ent = ME || {};
  const sub = ent.subscription || null;
  const trial = ent.trial || {};
  const isStaff = !!ent.isStaff;
  const licensed = !!ent.licensed;
  const daysLeft = sub ? Number(sub.daysLeft) : NaN;
  const status = sub ? String(sub.status || '') : '';
  const active = !!sub && Number.isFinite(daysLeft) ? daysLeft > 0 : (status === 'active' || status === 'trialing');
  const expired = !!sub && (!active || status === 'canceled');
  const trialing = status === 'trialing' || (active && String(sub.source || '') === 'trial');

  let pill = '<span class="dot"></span>未订阅';
  let pillKind = '';
  if (isStaff) { pill = '<span class="dot"></span>作者账号'; pillKind = 'info'; }
  else if (licensed && trialing) { pill = '<span class="dot"></span>试用中'; pillKind = 'warn'; }
  else if (licensed && active) { pill = '<span class="dot"></span>已订阅'; pillKind = 'ok'; }
  else if (expired) { pill = '<span class="dot"></span>已过期'; pillKind = 'bad'; }
  else if (licensed) { pill = '<span class="dot"></span>全站放行'; pillKind = 'info'; }

  const periodEnd = sub ? pick(sub, ['periodEnd', 'period_end'], '') : '';
  const planName = sub ? String(pick(sub, ['planName', 'plan_name'], '') || '') : '';
  const note = (() => {
    if (isStaff) return '管理员/开发者不受订阅限制，可正常使用全部功能。';
    if (!licensed && expired) return '订阅已过期。续费后立即恢复全部功能，剩余天数不会清零；从当前时间继续计算。';
    if (!licensed) return '尚未订阅。开通后解锁设备与工具的全部功能；也可以先领取试用。';
    if (trialing) return '试用期剩余 ' + daysLeft + ' 天。现在订阅不会浪费试用：续期从试用结束日开始叠加。';
    if (Number.isFinite(daysLeft) && daysLeft <= 7) return '订阅将在 7 天内到期，建议现在续费，避免工具动作被锁定。';
    if (licensed && active) return '订阅有效，全部功能已解锁。';
    return '当前无订阅限制（服务端可能关闭了强制订阅），可正常使用。';
  })();

  const meta = [
    planName || (trialing ? '免费试用' : ''),
    periodEnd ? (expired ? '已于 ' + fmtDate(periodEnd) + ' 到期' : '有效期至 ' + fmtDate(periodEnd)) : '',
    Number.isFinite(daysLeft) && daysLeft > 0 ? '剩余 ' + daysLeft + ' 天' : '',
  ].filter(Boolean).join(' · ');

  const big = Number.isFinite(daysLeft) && daysLeft > 0
    ? `<div class="sub-big"><b>${daysLeft}</b><span>天剩余</span></div>`
    : `<div class="sub-big muted"><b>—</b><span>${isStaff ? '免订阅' : '未开通'}</span></div>`;

  const actions =
    (active
      ? `<button class="btn pri" data-act="sub.renew">续费</button>`
      : `<button class="btn pri" data-act="sub.scrollPlans">选择套餐</button>`) +
    (trial.eligible
      ? `<button class="btn" data-act="sub.trial">领取 ${Number(trial.days) || 7} 天试用</button>`
      : '') +
    `<button class="btn ghost" data-act="sub.reload">${icon('refresh', 13)}刷新</button>`;

  return `<div class="card sub-hero ${active ? 'on' : (expired ? 'bad' : '')}">` +
    `<div class="sub-hero-main">` +
      `<span class="badge ${pillKind} sub-pill">${pill}</span>` +
      `<h2 class="sub-title">${esc(isStaff ? '作者账号免订阅' : (planName || (trialing ? '免费试用' : '尚未订阅')))}</h2>` +
      (meta ? `<div class="sub-meta">${esc(meta)}</div>` : '') +
      `<div class="sub-note">${esc(note)}</div>` +
      `<div class="sub-actions">${actions}</div>` +
    `</div>` +
    `<div class="sub-hero-side">${big}</div>` +
  `</div>`;
}

/* ── 套餐卡 ───────────────────────────────────────────────────────────── */
function planCard(p) {
  const code = String(pick(p, ['code', 'planCode', 'plan_code'], ''));
  const name = String(pick(p, ['name', 'planName', 'plan_name'], code || '套餐'));
  const days = Number(pick(p, ['durationDays', 'duration_days', 'days'], 0));
  const cents = planPriceField(p);
  const badgeText = String(pick(p, ['badge'], '') || '');
  const recommended = !!pick(p, ['recommended'], false) || /推荐|热|省/.test(badgeText);
  const unit = planUnit(days);
  const perMonth = days && days !== 30 ? Number(cents) / 100 / (days / 30) : null;
  const sub = perMonth && perMonth > 0 ? `约 ${fmtCents(Math.round(perMonth * 100))}/月` : '';
  return `<div class="plan-card${recommended ? ' rec' : ''}">` +
    `<div class="plan-top"><div class="plan-name">${esc(name)}</div>` +
      (badgeText ? `<span class="badge ${recommended ? 'info' : ''}">${esc(badgeText)}</span>` : '') +
    `</div>` +
    `<div class="plan-price"><b>${esc(fmtCents(cents))}</b><span>/${esc(unit || '份')}</span></div>` +
    `<div class="plan-sub">${esc([
      days ? days + ' 天有效期' : '',
      sub,
    ].filter(Boolean).join(' · '))}</div>` +
    `<ul class="plan-feats">` +
      `<li>${icon('check', 13)}设备与工具全部解锁</li>` +
      `<li>${icon('check', 13)}续费从到期日叠加</li>` +
      `<li>${icon('check', 13)}兑换码可等价开通</li>` +
    `</ul>` +
    `<button class="btn ${recommended ? 'pri' : ''} wide mt-12" data-act="sub.buy" data-code="${esc(code)}">立即订阅</button>` +
  `</div>`;
}

function renderPlans() {
  const box = $('planGrid');
  if (!box) return;
  if (!PLANS.length) {
    box.innerHTML = empty('暂无可用套餐', '管理员还没有配置套餐，或订阅接口尚未上线。', 'crown');
    return;
  }
  box.innerHTML = PLANS.map(planCard).join('');
}

/* ── 订单列表 ─────────────────────────────────────────────────────────── */
function orderRow(o) {
  const no = String(pick(o, ['orderNo', 'order_no'], ''));
  const planName = String(pick(o, ['planName', 'plan_name'], '') || pick(o, ['planCode', 'plan_code'], '') || '—');
  const cents = pick(o, ['amountCents', 'amount_cents', 'amount'], null);
  const st = String(pick(o, ['status'], ''));
  const [stText, stKind] = ORDER_STATUS[st] || [st || '—', ''];
  const created = pick(o, ['createdAt', 'created_at'], '');
  const paid = pick(o, ['paidAt', 'paid_at'], '');
  const payUrl = String(pick(o, ['payUrl', 'pay_url'], '') || '');
  return `<tr>` +
    `<td class="mono">${esc(no || '—')}</td>` +
    `<td>${esc(planName)}</td>` +
    `<td class="num">${esc(cents === null ? '—' : fmtCents(cents))}</td>` +
    `<td><span class="badge ${stKind}">${esc(stText)}</span></td>` +
    `<td class="muted nowrap">${esc(fmtDate(created))}</td>` +
    `<td class="muted nowrap">${esc(paid ? fmtDate(paid) : '—')}</td>` +
    `<td><div class="cell-actions">` +
      (st === 'pending' && payUrl
        ? `<button class="btn sm pri" data-act="sub.pay" data-url="${esc(payUrl)}">去支付</button>`
        : '') +
    `</div></td>` +
  `</tr>`;
}

function redrawOrders() {
  const box = $('subOrders');
  if (!box) return;
  if (!ORDERS.length) {
    box.innerHTML = empty('暂无订单', '下单后会在这里显示支付状态；兑换码开通不产生订单。', 'ticket');
    return;
  }
  box.innerHTML = `<div class="tbl-wrap"><table class="tbl"><thead><tr>` +
    `<th style="width:200px">订单号</th><th>套餐</th><th class="num" style="width:100px">金额</th>` +
    `<th style="width:100px">状态</th><th style="width:150px">创建时间</th><th style="width:150px">支付时间</th>` +
    `<th style="width:90px"></th></tr></thead><tbody>` +
    ORDERS.map(orderRow).join('') +
    `</tbody></table></div>` +
    `<div class="card-f small muted">共 ${ORDERS.length} 条，最多展示最近 20 条</div>`;
}

/* ── 数据加载 ─────────────────────────────────────────────────────────── */
async function loadMe() {
  const box = $('subHero');
  if (box) box.innerHTML = loading('读取订阅状态…');
  loadingMe = true;
  try {
    if (!state.token) throw new Error('登录已过期，请重新登录');
    const j = await api('/subscription/me');
    ME = j.data || {};
    if (box) box.innerHTML = subView();
  } catch (e) {
    ME = null;
    if (box) {
      box.innerHTML = `<div class="callout bad">${icon('alert', 16)}<div>` +
        `<b>订阅状态读取失败</b><div class="mt-8">${esc(e.message || '未知错误')}</div></div></div>`;
    }
  } finally {
    loadingMe = false;
    renderTrialCard();
  }
}

async function loadPlans() {
  const box = $('planGrid');
  const note = $('planNote');
  if (box) box.innerHTML = loading('读取套餐…');
  try {
    const j = await api('/subscription/plans');
    PLANS = asList(j.data);
    const sandbox = j.meta && j.meta.sandbox === true;
    if (note) {
      note.innerHTML = sandbox
        ? `<div class="callout warn" style="margin-bottom:10px">${icon('alert', 15)}<div>` +
          `当前支付通道为<b>沙箱环境</b>：下单不会产生真实扣款，支付页点「模拟支付成功」即可开通。` +
          `正式上线前管理员会切到生产通道。</div></div>`
        : '';
    }
    renderPlans();
  } catch (e) {
    PLANS = [];
    if (note) note.innerHTML = '';
    if (box) box.innerHTML = empty('套餐读取失败', e.message, 'alert');
  }
}

async function loadOrders() {
  const box = $('subOrders');
  if (box) box.innerHTML = loading('读取订单…');
  try {
    const j = await api('/subscription/orders?limit=20');
    ORDERS = asList(j.data);
    redrawOrders();
  } catch (e) {
    ORDERS = [];
    if (box) box.innerHTML = empty('订单读取失败', e.message, 'alert');
  }
}

function renderTrialCard() {
  const box = $('trialCard');
  if (!box) return;
  if (loadingMe) { box.innerHTML = loading(); return; }
  const ent = ME || {};
  const t = ent.trial || {};
  const isStaff = !!ent.isStaff;
  const active = !!ent.licensed;
  const days = Number(t.days) || 7;
  let body;
  if (isStaff || active) {
    body = `<div class="notice">${isStaff
      ? '作者账号不受订阅限制，无需领取试用。'
      : '当前已有有效订阅，试用名额会保留给真正需要的场景，无需领取。'}</div>`;
  } else if (t.enabled === false) {
    body = `<div class="notice">服务端未开放试用。可先选择套餐开通，或使用兑换码。</div>`;
  } else if (t.eligible) {
    body = `<div class="sub-trial"><div class="big">${days} 天</div>` +
      `<div class="hint">每个账号仅一次。领取后立即生效，期间全部功能解锁；之后订阅会从现在/试用到期日叠加。</div>` +
      `<button class="btn pri wide mt-12" data-act="sub.trial">领取 ${days} 天试用</button></div>`;
  } else if (t.used) {
    body = `<div class="notice">试用已领取过（每账号一次）。如需继续使用，请选择套餐开通。</div>` +
      `<button class="btn wide mt-12" data-act="sub.scrollPlans">选择套餐</button>`;
  } else {
    body = `<div class="notice">当前暂不可领取试用，可先选择套餐开通。</div>`;
  }
  box.innerHTML = body;
}

/* ── 支付页打开 ───────────────────────────────────────────────────────── */
function openPay(url) {
  const u = String(url || '');
  if (!/^https?:\/\//i.test(u) && !u.startsWith('/')) return toast('支付地址无效，请在订单列表刷新后重试', 'err');
  /* 注意：不能写 window.open(u, '_blank', 'noopener') —— 带 noopener 时规范要求返回 null，
     于是「弹窗被拦」会永远误报。这里先开窗再把 opener 掐掉，拿真实返回值判断是否被拦。 */
  let w = null;
  try { w = window.open(u, '_blank'); } catch (e) { /* 弹窗被拦 */ }
  try { if (w) w.opener = null; } catch (e) { /* 跨域时忽略 */ }
  if (!w) {
    toast('浏览器拦截了支付页，请允许弹窗后重试', 'warn');
    const m = openModal({
      title: '打开支付页面',
      width: 'narrow',
      body: `<div class="notice">浏览器拦截了新窗口。点击下面的按钮打开支付页；支付完成后回到本页点「刷新」。</div>`,
      footer: `<div class="sp"></div><button class="btn ghost" data-close>关闭</button>` +
        `<a class="btn pri" href="${esc(u)}" target="_blank" rel="noopener">打开支付页</a>`,
    });
    m.footer.querySelector('[data-close]').addEventListener('click', () => m.close());
  } else {
    toast('支付页已打开，完成后回到本页点「刷新」', 'ok');
  }
  setTimeout(() => { loadOrders(); }, 2500);
}

/* ── 校验：套餐/订单接口返回体 ─────────────────────────────────────────── */
function orderFromCreate(j) {
  const d = (j && j.data) || {};
  const order = d.order || d;
  const payUrl = pick(d, ['payUrl', 'pay_url'], '') || pick(order, ['payUrl', 'pay_url'], '');
  return { order, payUrl: String(payUrl || '') };
}

/** 下单：POST /subscription/orders {planCode}，拿到 payUrl 后开新窗口。 */
async function doBuy(btn, planCode) {
  const code = String(planCode || '').trim();
  if (!code) return toast('该套餐信息不完整，请刷新后重试', 'err');
  busy(btn, true, '下单中…');
  try {
    const j = await api('/subscription/orders', 'POST', { planCode: code });
    const { order, payUrl } = orderFromCreate(j);
    if (payUrl) {
      openPay(payUrl);
    } else {
      toast(j.message || '订单已创建（' + String(pick(order, ['orderNo', 'order_no'], '')) + '）', 'ok');
    }
    loadOrders();
  } catch (e) {
    toast(e.message || '下单失败', 'err');
  } finally {
    busy(btn, false);
  }
}

/* ── 视图 ─────────────────────────────────────────────────────────────── */
export default {
  label: '订阅',
  group: '工作台',
  rank: 0,
  async render({ el }) {
    el.innerHTML =
      pageHead({
        title: '订阅',
        sub: '全功能订阅制：开通后设备与工具动作全部解锁。支付、兑换与试用都在这一页完成。',
        actions: `<button class="btn sm ghost" data-act="sub.reload">${icon('refresh', 13)}刷新</button>`,
      }) +
      `<div id="subHero">${loading('读取订阅状态…')}</div>` +
      `<div class="mt-16"><div class="row" style="justify-content:space-between;margin-bottom:10px">` +
        `<div><b style="font-size:13px">选择套餐</b><span class="small muted" style="margin-left:8px">价格与有效期以服务端为准</span></div>` +
        `<span class="small muted">续费从到期日叠加，不浪费剩余天数</span></div>` +
        `<div id="planNote"></div>` +
        `<div class="plan-grid" id="planGrid">${loading('读取套餐…')}</div></div>` +
      `<div class="split even mt-16">` +
        `<div>${card({
          title: '兑换码',
          desc: '管理员/活动发放的兑换码。一码一次，兑换后立即开通或续期。',
          body:
            `<div class="row nowrap"><input class="input mono" id="redeemCode" placeholder="输入兑换码，如 KC-XXXX-XXXX-XXXX" ` +
              `autocomplete="off" spellcheck="false" data-input="sub.redeemInput">` +
              `<button class="btn pri" data-act="sub.redeem" style="flex:0 0 auto">兑换</button></div>` +
            `<div class="hint">兑换成功后权益立即生效，可在下方订单/状态卡看到到期时间。兑换码区分大小写不敏感（服务端统一处理）。</div>`,
        })}</div>` +
        `<div>${card({
          title: '免费试用',
          desc: '先试用再决定是否订阅。每个账号仅能领取一次。',
          body: `<div id="trialCard">${loading()}</div>`,
        })}</div>` +
      `</div>` +
      `<div class="mt-16">${card({
        title: '我的订单',
        desc: '最近 20 条订单。待支付订单在支付页完成付款后，回到这里刷新即可看到「已支付」。',
        flush: true,
        body: `<div id="subOrders">${loading('读取订单…')}</div>`,
      })}</div>`;

    loadMe();
    loadPlans();
    loadOrders();
  },
};

/* ── 动作 ─────────────────────────────────────────────────────────────── */
registerActions({
  'sub.reload': () => { loadMe(); loadPlans(); loadOrders(); },

  'sub.scrollPlans': () => {
    const box = $('planGrid');
    if (box) box.scrollIntoView({ behavior: 'smooth', block: 'center' });
  },

  'sub.buy': (btn) => doBuy(btn, btn.dataset.code),

  /* 续费 = 用当前套餐再下一单（服务端从 max(now, 到期日) 叠加）。
     试用/兑换/人工开通的 planCode 不是真实套餐（trial/redeem/admin/legacy），
     这类订阅点「续费」时引导去选套餐，避免 PLAN_NOT_FOUND。 */
  'sub.renew': (btn) => {
    const sub = (ME && ME.subscription) || null;
    const code = sub ? String(pick(sub, ['planCode', 'plan_code'], '')) : '';
    const plan = PLANS.find((p) => planCodeOf(p) === code);
    if (plan) return doBuy(btn, planCodeOf(plan));
    toast('当前订阅来自试用/兑换/人工开通，请选择下方套餐续费', 'warn');
    const box = $('planGrid');
    if (box) box.scrollIntoView({ behavior: 'smooth', block: 'center' });
  },

  'sub.pay': (btn) => openPay(btn.dataset.url),

  'sub.redeem': async (btn) => {
    const input = $('redeemCode');
    const code = String(input ? input.value : '').trim();
    if (!code) { if (input) input.focus(); return toast('请输入兑换码', 'err'); }
    busy(btn, true, '兑换中…');
    try {
      const j = await api('/subscription/redeem', 'POST', { code });
      toast(j.message || '兑换成功，订阅已开通', 'ok');
      if (input) input.value = '';
      await loadMe();
      loadOrders();
    } catch (e) {
      toast(e.message || '兑换失败', 'err');
    } finally {
      busy(btn, false);
    }
  },

  'sub.trial': async (btn) => {
    busy(btn, true, '领取中…');
    try {
      const j = await api('/subscription/trial', 'POST', {});
      toast(j.message || '试用已开通', 'ok');
      await loadMe();
      loadOrders();
    } catch (e) {
      toast(e.message || '领取失败', 'err');
      loadMe();
    } finally {
      busy(btn, false);
    }
  },

  'sub.redeemInput': () => { /* 占位：回车提交由下面的 keydown 处理 */ },
});

/* 兑换码输入框回车 = 兑换（委托注册表只监听 click/change/input/submit）。 */
document.addEventListener('keydown', (e) => {
  if (e.key !== 'Enter') return;
  const t = e.target;
  if (!t || t.id !== 'redeemCode') return;
  e.preventDefault();
  const btn = document.querySelector('[data-act="sub.redeem"]');
  if (btn && !btn.disabled) btn.click();
});