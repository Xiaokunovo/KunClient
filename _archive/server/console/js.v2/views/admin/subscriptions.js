/* 管理 › 订阅管理：统计、订单检索、人工开通/撤销、兑换码、套餐维护。
   接口口径见 docs/subscription-system.md 第 4.3 节（rank ≥ 2 才挂这个路由）。
   约定：金额服务端以「分」返回，页面只在展示/录入时做 分 ↔ 元 转换。 */
import { api } from '../../core/api.js';
import { registerActions } from '../../core/actions.js';
import { myRank } from '../../core/state.js';
import { renderUserSubscriptionBlock } from './userSubscription.js';
import {
  icon, esc, fmtDate, toast, busy, empty, loading, statCell,
  confirmDialog, openModal, copyText,
} from '../../core/ui.js';
import { pageHead, card } from '../../core/layout.js';

const $ = (id) => document.getElementById(id);

const pick = (o, keys, dft) => {
  for (const k of keys) {
    if (o && o[k] !== undefined && o[k] !== null && o[k] !== '') return o[k];
  }
  return dft;
};
const asList = (v) => {
  if (Array.isArray(v)) return v;
  if (v && Array.isArray(v.orders)) return v.orders;
  if (v && Array.isArray(v.codes)) return v.codes;
  if (v && Array.isArray(v.items)) return v.items;
  if (v && Array.isArray(v.rows)) return v.rows;
  if (v && Array.isArray(v.list)) return v.list;
  return [];
};
function fmtCents(cents) {
  const n = Number(cents);
  if (!Number.isFinite(n)) return '—';
  const yuan = n / 100;
  return '￥' + (Number.isInteger(yuan) ? String(yuan) : yuan.toFixed(2));
}
function yuanToCents(v) {
  const s = String(v == null ? '' : v).trim();
  if (!s) return null;
  const n = Number(s);
  if (!Number.isFinite(n) || n < 0) return null;
  return Math.round(n * 100);
}
const planPriceField = (p) => pick(p, ['priceCents', 'price_cents', 'amountCents', 'amount_cents', 'price'], 0);
const planCodeOf = (p) => String(pick(p, ['code', 'planCode', 'plan_code'], ''));
const planNameOf = (p) => String(pick(p, ['name', 'planName', 'plan_name'], planCodeOf(p) || '—'));
const planDaysOf = (p) => Number(pick(p, ['durationDays', 'duration_days', 'days'], 0));

const ORDER_STATUS = {
  pending: ['待支付', 'warn'],
  paid: ['已支付', 'ok'],
  closed: ['已关闭', ''],
  refunded: ['已退款', 'bad'],
};
const CODE_STATUS = {
  active: ['未使用', 'ok'],
  used: ['已使用', ''],
  disabled: ['已停用', 'bad'],
};

let STATS = null;
let PLANS = [];
let ORDERS = [];
let CODES = [];

/* ══════════════ 统计卡 ══════════════ */
function statCells(d) {
  const s = d || {};
  /* 字段名以 subscription.js 的 statsSummary() 为准，保留少量别名容错。 */
  const active = pick(s, ['activeSubscriptions', 'active', 'activeCount'], '—');
  const trialing = pick(s, ['trialSubscriptions', 'trialing', 'trials'], '—');
  const expiring = pick(s, ['subscriptionsExpiring7d', 'expiring7d', 'expiringSoon'], '—');
  const revenue = pick(s, ['subscriptionRevenue30dCents', 'revenue30dCents', 'revenue30d'], null);
  const paid = pick(s, ['paidSubscriptionOrders', 'paidOrders'], '—');
  const pending = pick(s, ['pendingSubscriptionOrders', 'pendingOrders'], null);
  const sandbox = pick(s, ['sandbox', 'paymentSandbox'], null);
  const sandboxOn = sandbox === true || sandbox === 1 || sandbox === '1' || sandbox === 'true';
  return [
    statCell('有效订阅', active, { cls: Number(active) > 0 ? 'ok' : '' }),
    statCell('试用中', trialing),
    statCell('7 天内到期', expiring, { cls: Number(expiring) > 0 ? 'bad' : '' }),
    statCell('30 天收入', revenue === null ? '—' : fmtCents(revenue), { cls: 'sm' }),
    statCell('已支付订单', paid),
    statCell('待支付订单', pending === null ? '—' : pending, { cls: Number(pending) > 0 ? 'bad' : 'sm' }),
    statCell('支付通道', sandbox === null ? '未知' : (sandboxOn ? '沙箱' : '生产'),
      { cls: sandbox === null ? 'sm' : (sandboxOn ? 'bad' : 'ok') }),
  ].join('');
}

async function loadStats() {
  const box = $('subStats');
  if (!box) return;
  try {
    const j = await api('/admin/subscription/stats');
    STATS = j.data || {};
    box.innerHTML = statCells(STATS);
  } catch (e) {
    box.innerHTML = statCell('订阅统计', '读取失败：' + e.message, { cls: 'sm' });
  }
}

/* ══════════════ 订单检索 ══════════════ */
function orderUser(o) {
  const name = pick(o, ['username', 'userName'], '');
  const id = pick(o, ['userId', 'user_id'], '');
  if (name && id) return `${name}（#${id}）`;
  if (name) return String(name);
  if (id) return '#' + id;
  return '—';
}

function renderOrders() {
  const box = $('subOrderList');
  if (!box) return;
  if (!ORDERS.length) {
    box.innerHTML = empty('没有符合条件的订单', '换个订单号/用户名关键词，或清空状态筛选。', 'ticket');
    return;
  }
  box.innerHTML = `<div class="tbl-wrap"><table class="tbl"><thead><tr>` +
    `<th style="width:190px">订单号</th><th>用户</th><th>套餐</th><th class="num" style="width:90px">金额</th>` +
    `<th style="width:90px">状态</th><th style="width:90px">渠道</th>` +
    `<th style="width:150px">创建时间</th><th style="width:150px">支付时间</th>` +
    `<th style="width:150px"></th>` +
    `</tr></thead><tbody>` +
    ORDERS.map((o) => {
      const st = String(pick(o, ['status'], ''));
      const [stText, stKind] = ORDER_STATUS[st] || [st || '—', ''];
      const paid = pick(o, ['paidAt', 'paid_at'], '');
      return `<tr>` +
        `<td class="mono">${esc(String(pick(o, ['orderNo', 'order_no'], '—')))}</td>` +
        `<td>${esc(orderUser(o))}</td>` +
        `<td>${esc(String(pick(o, ['planName', 'plan_name'], '') || pick(o, ['planCode', 'plan_code'], '') || '—'))}</td>` +
        `<td class="num">${esc(fmtCents(pick(o, ['amountCents', 'amount_cents', 'amount'], null)))}</td>` +
        `<td><span class="badge ${stKind}">${esc(stText)}</span></td>` +
        `<td class="muted">${esc(String(pick(o, ['provider'], '—')))}</td>` +
        `<td class="muted nowrap">${esc(fmtDate(pick(o, ['createdAt', 'created_at'], '')))}</td>` +
        `<td class="muted nowrap">${esc(paid ? fmtDate(paid) : '—')}</td>` +
        `<td><div class="cell-actions">` +
          (st === 'pending'
            ? `<button class="btn sm pri" data-act="as.orderPay" data-id="${Number(pick(o, ['id'], 0))}">确认支付</button>`
            : '') +
          `<button class="btn sm danger" data-act="as.orderDel" data-id="${Number(pick(o, ['id'], 0))}" ` +
            `data-no="${esc(String(pick(o, ['orderNo', 'order_no'], '')))}">删除</button>` +
        `</div></td>` +
      `</tr>`;
    }).join('') +
    `</tbody></table></div>`;
}

async function loadOrders() {
  const box = $('subOrderList');
  if (!box) return;
  box.innerHTML = loading('读取订单…');
  const query = $('subOrderQuery') ? $('subOrderQuery').value.trim() : '';
  const status = $('subOrderStatus') ? $('subOrderStatus').value : '';
  const qs = ['limit=50'];
  if (query) qs.push('query=' + encodeURIComponent(query));
  if (status) qs.push('status=' + encodeURIComponent(status));
  try {
    const j = await api('/admin/subscription/orders?' + qs.join('&'));
    const d = (j && j.data) || {};
    ORDERS = asList(d);
    renderOrders();
    if ($('subOrderTotal')) {
      $('subOrderTotal').textContent = d.total !== undefined
        ? '共 ' + d.total + ' 条，当前显示 ' + ORDERS.length + ' 条'
        : '当前显示 ' + ORDERS.length + ' 条';
    }
  } catch (e) {
    ORDERS = [];
    if (box) box.innerHTML = empty('订单读取失败', e.message, 'alert');
  }
}

/* ══════════════ 套餐列表（供下拉与维护） ══════════════ */
async function loadPlans() {
  try {
    const j = await api('/admin/subscription/plans');
    PLANS = asList(j.data);
  } catch (e) {
    /* 管理套餐接口异常时退回公开套餐，至少保证开通/生成下拉可用。 */
    try {
      const j = await api('/subscription/plans');
      PLANS = asList(j.data);
    } catch (e2) { PLANS = []; }
  }
  renderPlanSelects();
  renderPlanTable();
}

function planOptions(selected, pool) {
  return (pool || PLANS).map((p) => {
    const code = planCodeOf(p);
    const label = p.permanent ? `${esc(planNameOf(p))} · 永久` : `${esc(planNameOf(p))} · ${esc(fmtCents(planPriceField(p)))} / ${esc(planDaysOf(p) || '?')} 天`;
    return `<option value="${esc(code)}"${code === selected ? ' selected' : ''}>${label}</option>`;
  }).join('');
}

function renderPlanSelects() {
  // 永久套餐（permanent / 不发售）只在「人工开通」可选；
  // 「生成兑换码」「用户下单」都走不了它，直接从下拉里隐藏，免得选了被服务端打回。
  ['grantPlan', 'codePlan'].forEach((id) => {
    const sel = $(id);
    if (!sel) return;
    const cur = sel.value;
    const pool = id === 'codePlan' ? PLANS.filter((p) => !p.permanent) : PLANS;
    sel.innerHTML = pool.length
      ? `<option value="">选择套餐…</option>` + planOptions(cur, pool)
      : `<option value="">（暂无套餐）</option>`;
  });
}

function renderPlanTable() {
  const box = $('planList');
  if (!box) return;
  if (!PLANS.length) {
    box.innerHTML = empty('暂无套餐', '服务端套餐种子未初始化，或接口不可用。', 'crown');
    return;
  }
  box.innerHTML = `<div class="tbl-wrap"><table class="tbl"><thead><tr>` +
    `<th style="width:110px">编码</th><th style="width:220px">名称</th>` +
    `<th style="width:130px">价格（元）</th><th style="width:100px">时长</th>` +
    `<th style="width:90px">上架</th><th style="width:100px"></th>` +
    `</tr></thead><tbody>` +
    PLANS.map((p) => {
      const code = planCodeOf(p);
      const active = p.active === true || p.active === 1 || p.active === '1' || p.active === undefined;
      return `<tr>` +
        `<td class="mono muted">${esc(code)}</td>` +
        `<td><input class="input" id="pn-${esc(code)}" value="${esc(planNameOf(p))}" maxlength="40"></td>` +
        `<td><input class="input narrow" id="pp-${esc(code)}" type="number" min="0" step="0.01" ` +
          `value="${esc((Number(planPriceField(p)) / 100).toFixed(2))}"></td>` +
        `<td class="muted nowrap">${esc(planDaysOf(p) || '—')} 天</td>` +
        `<td>` + (p.permanent
          ? `<span class="badge">不发售</span>`
          : `<button class="sw ${active ? 'on' : ''}" role="switch" aria-checked="${active ? 'true' : 'false'}" ` +
            `data-act="as.planToggle" data-code="${esc(code)}" aria-label="上架状态"></button>`) +
        `</td>` +
        `<td><div class="cell-actions"><button class="btn sm pri" data-act="as.planSave" data-code="${esc(code)}">保存</button></div></td>` +
      `</tr>`;
    }).join('') +
    `</tbody></table></div>` +
    `<div class="card-f small muted">改价只影响新订单，历史订单金额不变；下架后该套餐不再出现在用户订阅页。` +
    `<b>永久订阅</b>固定「不发售」：不在用户套餐列表、不能下单、不能生成兑换码，只能从左侧「人工开通」勾选永久发放。</div>`;
}

/* ══════════════ 兑换码 ══════════════ */
function renderCodes() {
  const box = $('codeList');
  if (!box) return;
  if (!CODES.length) {
    box.innerHTML = empty('暂无兑换码', '生成后会出现在这里；明文只在生成成功时显示一次。', 'ticket');
    return;
  }
  box.innerHTML =
    `<div class="toolbar" style="padding:10px 16px 0">` +
      `<span class="small muted">共 ${CODES.length} 条</span><span class="sp"></span>` +
      `<button class="btn sm ghost" data-act="as.codeRefresh">${icon('refresh', 13)}刷新</button>` +
    `</div>` +
    `<div class="tbl-wrap"><table class="tbl"><thead><tr>` +
    `<th style="width:170px">兑换码前缀</th><th style="width:200px">套餐</th>` +
    `<th style="width:110px">状态</th><th style="width:80px">使用次数</th>` +
    `<th style="width:180px">使用者</th><th style="width:150px">使用时间</th>` +
    `<th style="width:150px">创建时间</th><th style="width:80px"></th>` +
    `</tr></thead><tbody>` +
    CODES.map((c) => {
      const id = pick(c, ['id'], '');
      const prefix = String(pick(c, ['codePrefix', 'code_prefix', 'prefix'], '—'));
      const st = String(pick(c, ['status'], 'active'));
      const [stText, stKind] = CODE_STATUS[st] || [st, ''];
      const usedBy = pick(c, ['usedBy', 'used_by'], '');
      const maxUses = pick(c, ['maxUses', 'max_uses'], 1);
      const usedCount = pick(c, ['usedCount', 'used_count'], 0);
      return `<tr>` +
        `<td class="mono">${esc(prefix)}${prefix === '—' ? '' : '…'}</td>` +
        `<td>${esc(String(pick(c, ['planName', 'plan_name'], '') || pick(c, ['planCode', 'plan_code'], '') || '—'))}</td>` +
        `<td><span class="badge ${stKind}">${esc(stText)}</span></td>` +
        `<td class="num">${esc(usedCount)} / ${esc(maxUses)}</td>` +
        `<td>${esc(usedBy ? '#' + usedBy : '—')}</td>` +
        `<td class="muted nowrap">${esc(pick(c, ['usedAt', 'used_at'], '') ? fmtDate(pick(c, ['usedAt', 'used_at'], '')) : '—')}</td>` +
        `<td class="muted nowrap">${esc(fmtDate(pick(c, ['createdAt', 'created_at'], '')))}</td>` +
        `<td><div class="cell-actions">` +
          (st === 'active' && id !== ''
            ? `<button class="btn sm" data-act="as.codeDisable" data-id="${Number(id)}">停用</button>`
            : '') +
          (id !== ''
            ? `<button class="btn sm danger" data-act="as.codeDel" data-id="${Number(id)}" ` +
              `data-no="${esc(prefix)}">删除</button>`
            : '') +
        `</div></td>` +
      `</tr>`;
    }).join('') +
    `</tbody></table></div>`;
}

async function loadCodes() {
  const box = $('codeList');
  if (!box) return;
  box.innerHTML = loading('读取兑换码…');
  try {
    const j = await api('/admin/subscription/redeem-codes?limit=100');
    CODES = asList(j.data);
    renderCodes();
  } catch (e) {
    CODES = [];
    if (box) box.innerHTML = empty('兑换码读取失败', e.message, 'alert');
  }
}

/* 生成成功后的明文只展示一次：弹窗 + 一键复制 + 关闭即散。 */
function showGeneratedCodes(codes, j) {
  if (!codes.length) {
    toast((j && j.message) || '生成成功，但没有返回明文兑换码', 'ok');
    return;
  }
  const text = codes.join('\n');
  const m = openModal({
    title: '已生成 ' + codes.length + ' 个兑换码',
    width: 'wide',
    body:
      `<div class="callout warn">${icon('alert', 16)}<div>兑换码明文<b>只显示这一次</b>，关闭后列表只保留前缀。请立即复制或导出保存。</div></div>` +
      `<pre class="code-block" id="newCodes" style="margin-top:12px;max-height:300px">${esc(text)}</pre>` +
      `<div class="hint">每个兑换码只能使用一次；兑换后按对应套餐时长开通/续期。</div>`,
    footer: `<div class="sp"></div><button class="btn" data-copy>${icon('copy', 13)}复制全部</button>` +
      `<button class="btn pri" data-close>关闭</button>`,
  });
  m.footer.querySelector('[data-close]').addEventListener('click', () => m.close());
  m.footer.querySelector('[data-copy]').addEventListener('click', () => copyText(text, '已复制 ' + codes.length + ' 个兑换码'));
}

/* ══════════════ 视图 ══════════════ */
export default {
  label: '订阅管理',
  group: '管理',
  rank: 2,
  async render({ el }) {
    el.innerHTML =
      pageHead({
        title: '订阅管理',
        sub: '订阅统计、订单检索、人工开通/撤销、兑换码与套餐维护。改价只影响新订单，金额单位统一为「分」。',
        actions: `<button class="btn sm ghost" data-act="as.reload">${icon('refresh', 13)}刷新</button>`,
      }) +
      `<div class="stats" id="subStats">${statCell('订阅统计', '加载中…', { cls: 'sm' })}</div>` +

      (myRank() >= 3
        ? `<div class="mt-16">${card({
            title: '用户订阅查询（开发者）',
            desc: '按用户 ID 或用户名查询任意用户的订阅状态，并可直接修改到期时间（+N 天 / 设为 N 天 / 设到期日 / 永久）。仅开发者（rank 3）可见可用。',
            body:
              `<div class="row nowrap">` +
                `<input class="input grow" id="devSubQuery" placeholder="用户 ID 或用户名…">` +
                `<button class="btn pri" data-act="as.devSubQuery" style="flex:0 0 auto">查询</button>` +
              `</div>` +
              `<div id="devSubResult" class="mt-8"></div>`,
          })}</div>`
        : '') +

      `<div class="mt-16">${card({
        title: '订单检索',
        desc: '按订单号 / 用户名 / 用户 ID 搜索，或按状态筛选。金额为服务端计算的实付金额。',
        flush: true,
        body:
          `<div style="padding:12px 16px 0"><div class="toolbar">` +
            `<input class="input grow" id="subOrderQuery" placeholder="搜索订单号 / 用户名 / 用户 ID…" data-input="as.filter">` +
            `<select class="select" id="subOrderStatus" data-change="as.filter" style="width:140px">` +
              `<option value="">全部状态</option><option value="pending">待支付</option>` +
              `<option value="paid">已支付</option><option value="closed">已关闭</option>` +
              `<option value="refunded">已退款</option></select>` +
            `<span class="sp"></span><span class="small muted" id="subOrderTotal"></span>` +
          `</div></div>` +
          `<div id="subOrderList">${loading()}</div>`,
      })}</div>` +

      `<div class="split even mt-16">` +
        `<div>${card({
          title: '人工开通 / 撤销',
          desc: '线下收款后由管理员手工开通；撤销用于退款后收回权益，订单记录保留。',
          body:
            `<div class="sec"><div class="t">人工开通</div>` +
              `<div class="row nowrap">` +
                `<input class="input" id="grantUser" placeholder="用户名或用户 ID">` +
                `<select class="select" id="grantPlan" style="width:200px"></select>` +
              `</div>` +
              `<div class="row nowrap mt-8">` +
                `<input class="input" id="grantDays" type="number" min="1" max="3650" placeholder="或按天数开通（可选）" style="width:180px">` +
                `<input class="input" id="grantNote" placeholder="备注（审计事件会记录）">` +
                `<button class="btn pri" data-act="as.grant" style="flex:0 0 auto">开通</button>` +
              `</div>` +
              `<div class="row nowrap mt-8">` +
                `<label class="small muted" style="display:flex;align-items:center;gap:6px;cursor:pointer">` +
                  `<input type="checkbox" id="grantPermanent"> 开通永久（不按天数）` +
                `</label>` +
              `</div>` +
              `<div class="hint">填天数则忽略套餐按天数开通；不填天数则按所选套餐时长。续期从 max(今天, 当前到期日) 起算。` +
              `勾选「开通永久」则直接给永久权益（9999-12-31 到期）——永久套餐<b>不发售</b>，只能在这里人工发放。</div>` +
            `</div>` +
            `<div class="sec"><div class="t">撤销权益</div>` +
              `<div class="row nowrap">` +
                `<input class="input" id="revokeUser" placeholder="用户 ID 或用户名" style="width:170px">` +
                `<input class="input" id="revokeReason" placeholder="撤销原因（退款单号等）">` +
                `<button class="btn danger" data-act="as.revoke" style="flex:0 0 auto">撤销</button>` +
              `</div>` +
              `<div class="hint">撤销立即失效，退款在线下处理；订单与审计事件保留。</div>` +
            `</div>`,
        })}</div>` +
        `<div>${card({
          title: '生成兑换码',
          desc: '明文只在生成成功时显示一次，列表只显示前缀（服务端只存 SHA-256）。',
          body:
            `<div class="field"><label for="codePlan">绑定套餐</label>` +
              `<select class="select" id="codePlan"></select></div>` +
            `<div class="field"><label for="codeCount">生成数量 <span class="opt">1-100</span></label>` +
              `<div class="row nowrap"><input class="input narrow" id="codeCount" type="number" min="1" max="100" value="10">` +
              `<input class="input" id="codeNote" placeholder="备注（可选）"></div></div>` +
            `<button class="btn pri wide" data-act="as.codeGen">生成兑换码</button>` +
            `<div class="hint" style="margin-top:8px">生成后请立即复制；页面刷新后无法再取回明文。</div>`,
        })}</div>` +
      `</div>` +

      `<div class="mt-16">${card({
        title: '套餐维护',
        desc: '改名 / 改价 / 上下架。价格录入单位是「元」，提交时换算为「分」。',
        flush: true,
        body: `<div id="planList">${loading()}</div>`,
      })}</div>` +

      `<div class="mt-16">${card({
        title: '兑换码列表',
        desc: '最近 100 个。已使用 / 已停用的码不能再兑换。',
        actions: `<button class="btn sm ghost" data-act="as.codeReload">${icon('refresh', 13)}刷新</button>`,
        flush: true,
        body: `<div id="codeList">${loading()}</div>`,
      })}</div>`;

    loadStats();
    loadPlans();
    loadOrders();
    loadCodes();
  },
};

/* ══════════════ 动作 ══════════════ */
registerActions({
  'as.reload': () => { loadStats(); loadPlans(); loadOrders(); loadCodes(); },
  'as.filter': () => loadOrders(),

  /* ── 开发者：任意用户订阅查询与修改 ── */
  'as.devSubQuery': async () => {
    const input = $('devSubQuery');
    const box = $('devSubResult');
    if (!input || !box) return;
    await renderUserSubscriptionBlock(box, input.value, () => loadStats());
  },

  /* ── 人工开通 / 撤销 ── */
  'as.grant': async (btn) => {
    const refRaw = ($('grantUser') ? $('grantUser').value : '').trim();
    if (!refRaw) return toast('请填写用户名或用户 ID', 'err');
    const planCode = $('grantPlan') ? $('grantPlan').value : '';
    const daysRaw = $('grantDays') ? $('grantDays').value.trim() : '';
    const note = $('grantNote') ? $('grantNote').value.trim() : '';
    const body = { note };
    if (/^\d+$/.test(refRaw)) body.userId = Number(refRaw);
    else body.username = refRaw;
    const permanent = $('grantPermanent') ? $('grantPermanent').checked : false;
    if (permanent) {
      // 永久优先：天数与套餐都不参与计算（服务端同样以 permanent 为准）。
      body.permanent = true;
    } else if (daysRaw) {
      const n = Number(daysRaw);
      if (!Number.isInteger(n) || n <= 0) return toast('天数需为正整数', 'err');
      body.days = n;
    } else if (planCode) {
      body.planCode = planCode;
    } else {
      return toast('请选择套餐、填写开通天数，或勾选「开通永久」', 'err');
    }
    if (permanent) {
      const ok = await confirmDialog({
        title: '开通永久订阅',
        message: '确定给「' + refRaw + '」开通永久订阅？\n\n永久 = 到期日 9999-12-31，此后不再需要续费。' +
          '该操作会记入审计事件，且「撤销权益」仍然可以收回。',
        okText: '开通永久',
      });
      if (!ok) return;
    }
    busy(btn, true, '开通中…');
    try {
      const j = await api('/admin/subscription/grant', 'POST', body);
      toast(j.message || '已开通', 'ok');
      if ($('grantDays')) $('grantDays').value = '';
      if ($('grantNote')) $('grantNote').value = '';
      if ($('grantPermanent')) $('grantPermanent').checked = false;
      loadStats(); loadOrders(); loadCodes();
    } catch (e) {
      toast(e.message, 'err');
    } finally {
      busy(btn, false);
    }
  },

  'as.revoke': async (btn) => {
    const raw = ($('revokeUser') ? $('revokeUser').value : '').trim();
    if (!raw) return toast('请填写用户 ID 或用户名', 'err');
    const reason = $('revokeReason') ? $('revokeReason').value.trim() : '';
    const body = { reason };
    if (/^\d+$/.test(raw)) body.userId = Number(raw);
    else body.username = raw;
    const ok = await confirmDialog({
      title: '撤销订阅权益',
      message: '确定撤销「' + raw + '」的订阅权益？\n\n撤销后该账号立即失去订阅，订单记录保留（退款请在线下处理）。' +
        (reason ? '\n\n原因：' + reason : ''),
      okText: '撤销',
      danger: true,
    });
    if (!ok) return;
    busy(btn, true, '撤销中…');
    try {
      const j = await api('/admin/subscription/revoke', 'POST', body);
      toast(j.message || '已撤销', 'ok');
      if ($('revokeReason')) $('revokeReason').value = '';
      loadStats(); loadOrders();
    } catch (e) {
      toast(e.message, 'err');
    } finally {
      busy(btn, false);
    }
  },

  /* ── 兑换码 ── */
  'as.codeGen': async (btn) => {
    const planCode = $('codePlan') ? $('codePlan').value : '';
    if (!planCode) return toast('请选择绑定套餐', 'err');
    const count = Number($('codeCount') ? $('codeCount').value : 0);
    if (!Number.isInteger(count) || count < 1 || count > 100) return toast('生成数量需为 1-100 的整数', 'err');
    const note = $('codeNote') ? $('codeNote').value.trim() : '';
    busy(btn, true, '生成中…');
    try {
      const j = await api('/admin/subscription/redeem-codes', 'POST', { planCode, count, note });
      const d = (j && j.data) || {};
      const raw = Array.isArray(d) ? d : asList(d.codes || d.items || d.list);
      const codes = raw.map((x) => String(typeof x === 'string' ? x
        : pick(x, ['code', 'codePlain', 'plain', 'codeStr', 'code_str'], ''))).filter(Boolean);
      showGeneratedCodes(codes, j);
      if ($('codeNote')) $('codeNote').value = '';
      loadCodes();
      loadStats();
    } catch (e) {
      toast(e.message, 'err');
    } finally {
      busy(btn, false);
    }
  },

  'as.codeReload': () => loadCodes(),

  /* ── 兑换码删除（2026-11）──
     只删码本身，已兑换开通的订阅不动（那是用户权益，不随码消失）。 */
  'as.codeDel': async (btn) => {
    const id = Number(btn.dataset.id);
    if (!id) return;
    const prefix = btn.dataset.no || '';
    const ok = await confirmDialog({
      title: '删除兑换码',
      message: '确定删除兑换码「' + prefix + '…」？\n\n· 删除后该码立即失效，不能再兑换；\n' +
        '· 已经用它兑换过的用户，订阅**不受影响**；\n· 操作会写入审计事件。',
      okText: '删除',
      danger: true,
    });
    if (!ok) return;
    busy(btn, true, '删除中…');
    try {
      const j = await api('/admin/subscription/redeem-codes/' + id, 'DELETE');
      toast(j.message || '已删除', 'ok');
      loadCodes(); loadStats();
    } catch (e) {
      toast(e.message, 'err');
    } finally {
      busy(btn, false);
    }
  },
  'as.codeRefresh': () => loadCodes(),

  /* ── 订单：确认支付 / 删除 ──
     确认支付 = 真实渠道（爱发电等）到账后的人工确认，会开通订阅；
     删除 = 只清账目记录，不动订阅。两者语义完全不同，弹窗里写清楚。 */
  'as.orderPay': async (btn) => {
    const id = Number(btn.dataset.id);
    if (!id) return;
    const ok = await confirmDialog({
      title: '确认订单已支付',
      message: '确认这笔订单的款项已经到账？\n\n确认后将立即为该用户开通/叠加订阅。' +
        '请先在爱发电等渠道核对到账记录，再点确认。',
      okText: '确认到账',
    });
    if (!ok) return;
    busy(btn, true, '确认中…');
    try {
      const j = await api('/admin/subscription/orders/' + id + '/pay', 'POST', {});
      toast(j.message || '已确认支付', 'ok');
      loadOrders(); loadStats();
    } catch (e) {
      toast(e.message, 'err');
    } finally {
      busy(btn, false);
    }
  },
  'as.orderDel': async (btn) => {
    const id = Number(btn.dataset.id);
    if (!id) return;
    const no = btn.dataset.no || ('#' + id);
    const ok = await confirmDialog({
      title: '删除订单',
      message: '确定删除订单「' + no + '」？\n\n· 只删除这条订单记录，**不会**改变用户的订阅；\n' +
        '· 想收回权益请用「撤销权益」；\n· 删除后无法在后台恢复（审计事件保留）。',
      okText: '删除',
      danger: true,
    });
    if (!ok) return;
    busy(btn, true, '删除中…');
    try {
      const j = await api('/admin/subscription/orders/' + id, 'DELETE');
      toast(j.message || '已删除', 'ok');
      loadOrders(); loadStats();
    } catch (e) {
      toast(e.message, 'err');
    } finally {
      busy(btn, false);
    }
  },

  'as.codeDisable': async (btn) => {
    const id = Number(btn.dataset.id);
    if (!id) return;
    const ok = await confirmDialog({
      title: '停用兑换码',
      message: '停用这个兑换码？停用后用户无法再用它兑换，已兑换的订阅不受影响。',
      okText: '停用',
      danger: true,
    });
    if (!ok) return;
    busy(btn, true, '停用中…');
    try {
      const j = await api('/admin/subscription/redeem-codes/' + id, 'PUT', { status: 'disabled' });
      toast(j.message || '已停用', 'ok');
      loadCodes();
    } catch (e) {
      toast(e.message, 'err');
    } finally {
      busy(btn, false);
    }
  },

  /* ── 套餐维护 ── */
  'as.planToggle': (btn) => {
    const on = !btn.classList.contains('on');
    btn.classList.toggle('on', on);
    btn.setAttribute('aria-checked', on ? 'true' : 'false');
  },

  'as.planSave': async (btn) => {
    const code = btn.dataset.code;
    const plan = PLANS.find((p) => planCodeOf(p) === code);
    const nameEl = $('pn-' + code);
    const priceEl = $('pp-' + code);
    if (!nameEl || !priceEl || !plan) return toast('套餐行已失效，请刷新后重试', 'err');
    const name = nameEl.value.trim();
    if (!name) return toast('套餐名称不能为空', 'err');
    const priceCents = yuanToCents(priceEl.value);
    if (priceCents === null) return toast('价格格式不正确（元，最多两位小数）', 'err');
    const sw = btn.closest('tr') ? btn.closest('tr').querySelector('[data-act="as.planToggle"]') : null;
    const active = sw ? sw.classList.contains('on') : true;
    busy(btn, true, '保存中…');
    try {
      const j = await api('/admin/subscription/plans/' + encodeURIComponent(code), 'PUT', {
        name, priceCents, active,
      });
      toast(j.message || '套餐已保存', 'ok');
      loadPlans();
      loadStats();
    } catch (e) {
      toast(e.message, 'err');
    } finally {
      busy(btn, false);
    }
  },
});