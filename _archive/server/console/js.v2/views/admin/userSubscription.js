/* 管理 › 用户订阅时间：任意用户订阅查询与修改（仅 developer rank 3 可见可用）。
   服务端接口（rank 3 专用）：
     GET  /admin/subscription/user?ref=<id|用户名>   查询任意用户订阅详情
     POST /admin/subscription/set-period            修改到期时间（加天 / 设天数 / 设到期日 / 永久）
   撤销沿用 rank≥2 的 POST /admin/subscription/revoke。 */
import { api } from '../../core/api.js';
import {
  esc, fmtDate, toast, busy, confirmDialog, openModal,
} from '../../core/ui.js';


/* ── 展示：订阅概要（弹窗/查询结果共用）───────────────────────────────── */
export function entBlockHTML(d) {
  const ent = d || {};
  const sub = ent.subscription || null;
  const isStaff = !!ent.isStaff;
  const rows = [];
  const kv = (k, v) => rows.push(`<div class="cur"><b>${esc(k)}</b> ${esc(String(v))}</div>`);

  if (ent.user) {
    const u = ent.user;
    const role = u.role === 'developer' ? '开发者' : u.role === 'admin' ? '管理员' : '普通用户';
    kv('用户', `#${Number(u.id)} · ${u.username} · ${role}`);
  }
  if (isStaff) {
    kv('订阅', '免订阅（管理员 / 开发者不受订阅限制）');
    return `<div class="sec"><div class="t">当前状态</div>${rows.join('')}</div>`;
  }
  if (!sub) {
    kv('订阅', '未订阅');
    return `<div class="sec"><div class="t">当前状态</div>${rows.join('')}</div>`;
  }
  const permanent = !!sub.permanent;
  const end = sub.periodEnd ? fmtDate(sub.periodEnd) : '—';
  const daysLeft = Number(sub.daysLeft);
  kv('套餐', String(sub.planName || sub.planCode || '订阅'));
  kv('状态', String(sub.status || '—') + (sub.source ? ` · ${sub.source}` : ''));
  kv('到期日', permanent ? '永久（9999-12-31）' : end);
  kv('剩余', permanent ? '永久' : (Number.isFinite(daysLeft) ? daysLeft + ' 天' : '—'));
  return `<div class="sec"><div class="t">当前状态</div>${rows.join('')}</div>`;
}

/* ── 动作区 HTML：快捷按钮 + 自定义到期（绑定后即可用）─────────────────── */
export function userSubscriptionActionsHTML(ref) {
  const r = esc(String(ref || ''));
  return `<div class="sec"><div class="t">快捷调整（仅开发者）</div>` +
    `<div class="row nowrap">` +
      `<button class="btn" data-act="usrsub.add" data-ref="${r}" data-days="7">+7 天</button>` +
      `<button class="btn" data-act="usrsub.add" data-ref="${r}" data-days="30">+30 天</button>` +
      `<button class="btn" data-act="usrsub.add" data-ref="${r}" data-days="365">+365 天</button>` +
      `<button class="btn pri" data-act="usrsub.permanent" data-ref="${r}">设为永久</button>` +
    `</div>` +
    `<div class="row nowrap mt-8">` +
      `<input class="input narrow us-days" type="number" min="1" max="36500" placeholder="天数">` +
      `<button class="btn" data-act="usrsub.setDays" data-ref="${r}">设为 N 天</button>` +
      `<input class="input us-date" type="date" style="width:150px">` +
      `<button class="btn" data-act="usrsub.setDate" data-ref="${r}">设为到期日</button>` +
    `</div>` +
    `<div class="row nowrap mt-8">` +
      `<input class="input grow us-note" placeholder="备注（审计事件会记录，可留空）">` +
      `<button class="btn danger" data-act="usrsub.revoke" data-ref="${r}">撤销权益</button>` +
    `</div>` +
    `<div class="hint">「设为到期日」直接覆盖现有到期日（可缩短）；「+N 天」在未到期时从现有到期日叠加；「设为永久」= 到期日 9999-12-31。全部写入审计事件。</div>` +
  `</div>`;
}

async function fetchEnt(ref) {
  const j = await api('/admin/subscription/user?ref=' + encodeURIComponent(ref));
  return (j && j.data) || {};
}

async function postPeriod(body, btn) {
  busy(btn, true, '更新中…');
  try {
    const j = await api('/admin/subscription/set-period', 'POST', body);
    toast(j.message || '已更新', 'ok');
    return (j && j.data) || {};
  } finally {
    busy(btn, false);
  }
}

/* 每个动作块只绑定一次（防止重复渲染时双倍触发）。 */
const wired = new WeakSet();

/** 绑定容器内动作按钮；onChanged(ent) 在每次成功后回调（服务端新状态）。 */
export function wireUserSubscriptionActions(root, onChanged) {
  if (!root || wired.has(root)) return;
  wired.add(root);
  root.addEventListener('click', async (e) => {
    const el = e.target.closest('[data-act]');
    if (!el || !root.contains(el)) return;
    const act = el.dataset.act;
    const r = String(el.dataset.ref || '').trim();
    if (!r) return;
    const note = (root.querySelector('.us-note') || {}).value || '';
    const done = (d) => { if (onChanged) onChanged(d); };
    try {
      if (act === 'usrsub.add') {
        const days = Number(el.dataset.days);
        if (!days) return;
        done(await postPeriod({ ref: r, addDays: days, note }, el));
      } else if (act === 'usrsub.setDays') {
        const input = root.querySelector('.us-days');
        const days = Number(input && input.value);
        if (!Number.isInteger(days) || days < 1 || days > 36500) {
          toast('天数需为 1-36500 的整数', 'err');
          return;
        }
        done(await postPeriod({ ref: r, setDays: days, note }, el));
      } else if (act === 'usrsub.setDate') {
        const input = root.querySelector('.us-date');
        const v = input && input.value;
        if (!v) { toast('请选择到期日', 'err'); return; }
        done(await postPeriod({ ref: r, periodEnd: v, note }, el));
      } else if (act === 'usrsub.permanent') {
        const ok = await confirmDialog({
          title: '设置为永久',
          message: '将该账号设置为永久订阅（到期日 9999-12-31）？',
          okText: '设为永久',
        });
        if (!ok) return;
        done(await postPeriod({ ref: r, permanent: true, note }, el));
      } else if (act === 'usrsub.revoke') {
        const ok = await confirmDialog({
          title: '撤销权益',
          message: '撤销后该账号立即失去订阅；退款在线下处理，订单与审计事件保留。',
          okText: '撤销',
          danger: true,
        });
        if (!ok) return;
        const payload = /^\d+$/.test(r)
          ? { userId: Number(r), reason: note || '开发者撤销' }
          : { username: r, reason: note || '开发者撤销' };
        busy(el, true, '撤销中…');
        try {
          const j = await api('/admin/subscription/revoke', 'POST', payload);
          toast(j.message || '已撤销', 'ok');
          done((j && j.data) || {});
        } finally {
          busy(el, false);
        }
      }
    } catch (err) {
      toast((err && err.message) || '操作失败', 'err');
    }
  });
}

/* 查询结果块：概要 + 动作区，给「订阅管理」页的查询卡用；onChanged 成功回调。 */
export async function renderUserSubscriptionBlock(host, ref, onChanged) {
  const r = String(ref || '').trim();
  if (!r) { toast('请填写用户 ID 或用户名', 'err'); return; }
  host.innerHTML = '<div class="loading">查询中…</div>';
  let ent;
  try {
    ent = await fetchEnt(r);
  } catch (e) {
    host.innerHTML = '';
    toast((e && e.message) || '查询失败', 'err');
    return;
  }
  const username = ent.user ? ent.user.username : r;
  host.innerHTML =
    `<div class="sec"><div class="t">查询结果 · ${esc(username)}（#${Number(ent.user ? ent.user.id : 0)}）</div></div>` +
    entBlockHTML(ent) +
    userSubscriptionActionsHTML(r);
  const refresh = (dNew) => {
    const merged = dNew && dNew.user ? dNew : Object.assign({}, ent, dNew);
    ent = merged;
    host.innerHTML =
      `<div class="sec"><div class="t">查询结果 · ${esc(username)}（#${Number(ent.user ? ent.user.id : 0)}）</div></div>` +
      entBlockHTML(ent) +
      userSubscriptionActionsHTML(r);
    bind();
    if (onChanged) onChanged(ent);
  };
  const bind = () => wireUserSubscriptionActions(host, refresh);
  bind();
}

/* 整个弹窗：查询 → 显示 → 可反复修改（用户管理页复用）。
   onChanged：每次操作成功后回调（如让用户列表刷新订阅列）。 */
export async function openUserSubscriptionModal(ref, onChanged) {
  const r = String(ref || '').trim();
  if (!r) return toast('请填写用户 ID 或用户名', 'err');
  let ent;
  try {
    ent = await fetchEnt(r);
  } catch (e) {
    toast((e && e.message) || '查询失败', 'err');
    return;
  }
  const username = ent.user ? ent.user.username : r;
  const m = openModal({
    title: '订阅时间 · ' + username,
    width: 'wide',
    body:
      `<div id="usEntBlock">${entBlockHTML(ent)}</div>` +
      `<div id="usActBlock">${userSubscriptionActionsHTML(r)}</div>`,
    footer: `<div class="sp"></div><button class="btn" data-close>关闭</button>`,
  });
  m.footer.querySelector('[data-close]').addEventListener('click', () => m.close());
  const rerender = (dNew) => {
    const merged = dNew && dNew.user ? dNew : Object.assign({}, ent, dNew);
    const blk = m.body.querySelector('#usEntBlock');
    if (blk) blk.innerHTML = entBlockHTML(merged);
    if (onChanged) onChanged(merged);
  };
  wireUserSubscriptionActions(m.body.querySelector('#usActBlock'), rerender);
}
