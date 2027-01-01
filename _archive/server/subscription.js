/**
 * KunClient 订阅系统 —— 服务端内核（2026-11）
 *
 * 唯一口径见 docs/subscription-system.md。本文件负责：
 *   ① 建表 + 套餐种子 + 旧 VIP/卡密数据迁移；
 *   ② entitlementOf —— 登录 / /profile / /subscription/me 共用的权益裁决；
 *   ③ 用户端 API（套餐、我的权益、下单、轮询、兑换、试用）；
 *   ④ 支付页 /pay/:token 与沙箱确认（仅非生产 + payment.sandbox=true）；
 *   ⑤ 管理端 API（统计、订单、人工开通/撤销、套餐、兑换码）；
 *   ⑥ 限流 / 幂等 / 审计事件。
 *
 * 依赖注入（getDb/saveDb/getSetting/...）由 server.js 提供：
 * 本模块**不直接 require server.js**，避免循环依赖，也方便单测。
 *
 * 约定：
 *   · 数据库列名 snake_case，对外 JSON camelCase（与文档第 3 节 entitlement 一致）；
 *   · 金额一律「分」整数，服务端按套餐价计算，绝不信任客户端传的金额；
 *   · 所有时间用 UTC ISO 字符串；与 SQLite 比较时统一包 datetime()。
 */
'use strict';

const crypto = require('crypto');

const DAY_MS = 24 * 60 * 60 * 1000;
const ORDER_TTL_DEFAULT_MIN = 15;
// 兑换码字符集：去掉易混的 0/O/1/I，32 进制；16 位 ≈ 80 bit 熵。
const CODE_ALPHABET = 'ABCDEFGHJKLMNPQRSTUVWXYZ23456789';
// 内置兜底套餐（config.js 的 DEFAULTS 也有一份，两边一致；seed 只补不覆盖）。
const FALLBACK_PLANS = [
  { code: 'monthly', name: '月度订阅', price_cents: 2800, duration_days: 30, badge: '', sort: 10 },
  { code: 'yearly', name: '年度订阅', price_cents: 12800, duration_days: 365, badge: '', sort: 20 },
];

// ── 永久（内部套餐，2026-11）──────────────────────────────────────────────
// 用户要求「增加永久但是不发售」：
//   · 它必须**存在**（后台人工开通、兑换码都能选它），否则遇到终身用户没有档位；
//   · 但它**不能卖** —— 不在公开套餐列表、不能下单、不能出兑换码。
// 实现用的是「一张远期到期日」而不是新状态：所有基于日期比较的逻辑（是否过期、
// SQL datetime('now')、旧客户端的 vip_expire_at）天然成立，不需要改表结构。
// 9999-12-31 与旧服务端 PERMANENT_VIP_ISO 同一口径，历史永久会员迁移过来无差异。
const FOREVER_DAYS = 36500;                       // ≈100 年，clamp 上限也是它
const FOREVER_END_ISO = '9999-12-31T00:00:00.000Z';
const PERMANENT_PLAN_CODE = 'forever';
const PERMANENT_PLAN = {
  code: PERMANENT_PLAN_CODE, name: '永久订阅', price_cents: 0,
  duration_days: FOREVER_DAYS, badge: '', sort: 999,
  // active=0 → 不上架（公开列表拿不到）；saleable=0 → 禁止任何售卖路径
  active: 0, saleable: 0,
};
// 非套餐来源的展示名（历史/卡密/人工/兑换/试用）
const SOURCE_PLAN_NAMES = {
  trial: '免费试用',
  legacy: '历史会员迁移',
  key: '卡密激活',
  admin: '人工开通',
  redeem: '兑换码开通',
};

function create(deps) {
  const {
    getDb, saveDb, cfg, getSetting, setSetting,
    rowToObj, rowsToArr, clientIpOf, makeLimiter, rateLimited,
    authMiddleware, adminMiddleware, developerMiddleware, isStaff,
    isVipActive, isVipForever, daysLeftOf, effectiveVipLevel, VIP_LEVEL_LABEL,
  } = deps;

  // ── 数据库小工具（每次调用取当前 db：server.js 的 db 在 start() 里赋值）──
  const db = () => getDb();
  const one = (sql, params = []) => rowToObj(db().exec(sql, params));
  const all = (sql, params = []) => rowsToArr(db().exec(sql, params));
  const run = (sql, params = []) => db().run(sql, params);

  // ── 时间/字符串工具 ────────────────────────────────────────────────────
  const nowIso = () => new Date().toISOString();
  const isProduction = () => process.env.NODE_ENV === 'production';

  /** 兼容 'YYYY-MM-DD HH:MM:SS'（SQLite datetime）与 ISO 两种历史写法。 */
  function toDate(v) {
    if (!v) return null;
    const s = String(v);
    const d = new Date(s.includes('T') || s.includes('Z') ? s : s.replace(' ', 'T') + 'Z');
    return isNaN(d.getTime()) ? null : d;
  }
  const isoOrNull = (v) => { const d = toDate(v); return d ? d.toISOString() : null; };
  function addDaysIso(base, days) {
    const b = base ? toDate(base) : null;
    const start = b && b.getTime() > Date.now() ? b : new Date();
    return new Date(start.getTime() + Math.max(0, Number(days) || 0) * DAY_MS).toISOString();
  }
  const toInt = (v, dflt = 0) => {
    const n = parseInt(v, 10);
    return Number.isFinite(n) ? n : dflt;
  };
  const clamp = (n, min, max) => Math.min(max, Math.max(min, n));
  const escapeHtml = (s) => String(s ?? '')
    .replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;').replace(/'/g, '&#39;');

  // ── 配置 / 设置 ────────────────────────────────────────────────────────
  function subCfg() { return cfg.subscription || {}; }
  function payCfg() { return cfg.payment || {}; }
  /** 订阅系统部署开关（false = 本环境不启用订阅制，等价紧急回滚，避免误锁用户）。 */
  function subscriptionEnabled() { return subCfg().enabled !== false; }

  /** 沙箱支付是否可用：配置开 + 非 production（生产环境禁用沙箱，防白嫖）。 */
  function sandboxAllowed() {
    return !!(payCfg().sandbox) && !isProduction();
  }
  // ── 果仔支付 / 彩虹易支付 V1（MD5）──────────────────────────────────
  // 配置：payment.epay = { enabled, baseUrl, pid, key, channels, notifyUrl, returnUrl }
  // 文档（标准彩虹易支付 V1）：
  //   · 页面跳转下单：GET {base}/submit.php?pid=&type=alipay|wxpay&out_trade_no=&notify_url=&return_url=&name=&money=&sign=&sign_type=MD5
  //   · 异步通知：GET notify_url?pid=&trade_no=&out_trade_no=&type=&name=&money=&trade_status=TRADE_SUCCESS&sign=&sign_type=MD5
  //   · 查单：GET {base}/api.php?act=order&pid=&key=&out_trade_no=  → { code:1, status:1(已支付), money, trade_no, ... }
  // 签名：除 sign / sign_type / 空值外的参数按 key ASCII 升序拼 a=b&c=d 末尾直接接商户密钥，MD5 小写。
  function epayCfg() { return payCfg().epay || {}; }
  function epayPid() { return String(epayCfg().pid || process.env.PAYMENT_EPAY_PID || '').trim(); }
  function epayKey() { return String(epayCfg().key || process.env.PAYMENT_EPAY_KEY || '').trim(); }
  function epayBaseUrl() {
    const raw = String(epayCfg().baseUrl || process.env.PAYMENT_EPAY_BASE_URL || 'https://pay.lnnwxhn.cn').trim().replace(/\/+$/, '');
    return /^https?:\/\//i.test(raw) ? raw : 'https://' + raw;
  }
  function epayChannels() {
    const raw = epayCfg().channels;
    let list = Array.isArray(raw) ? raw : (typeof raw === 'string' ? raw.split(',') : ['alipay', 'wxpay']);
    list = list.map((s) => String(s || '').trim().toLowerCase()).filter((s) => s === 'alipay' || s === 'wxpay' || s === 'qqpay');
    list = Array.from(new Set(list));
    return list.length ? list : ['alipay', 'wxpay'];
  }
  function epayEnabled() {
    return !!(epayCfg().enabled && epayPid() && epayKey() && epayBaseUrl());
  }
  function epaySign(params, key) {
    const p = params || {};
    const keys = Object.keys(p)
      .filter((k) => k !== 'sign' && k !== 'sign_type' && p[k] !== undefined && p[k] !== null && String(p[k]) !== '')
      .sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
    const str = keys.map((k) => k + '=' + p[k]).join('&') + String(key == null ? '' : key);
    return crypto.createHash('md5').update(str, 'utf8').digest('hex');
  }
  function epayVerify(params) {
    const p = params || {};
    const key = epayKey();
    const got = String(p.sign || '').toLowerCase();
    if (!key || !/^[0-9a-f]{32}$/.test(got)) return false;
    const expect = epaySign(p, key);
    try {
      return crypto.timingSafeEqual(Buffer.from(got, 'utf8'), Buffer.from(expect, 'utf8'));
    } catch (e) { return false; }
  }
  function epayNotifyUrl() {
    const custom = String(epayCfg().notifyUrl || '').trim();
    if (custom) return custom;
    return String(cfg.publicUrl || '').trim().replace(/\/+$/, '') + '/api/v2/payment/epay/notify';
  }
  function epayReturnUrl() {
    const custom = String(epayCfg().returnUrl || '').trim();
    if (custom) return custom;
    return String(cfg.publicUrl || '').trim().replace(/\/+$/, '') + '/pay/epay/return';
  }
  /** 生成「跳转果仔支付收银台」的签名 URL（submit.php）。 */
  function epaySubmitUrl(order, channel) {
    const plan = planRow(order.plan_code);
    let name = String((plan && plan.name) || order.plan_code || '订阅').replace(/[\r\n"']/g, '').slice(0, 60);
    if (!/订阅/.test(name)) name += '订阅';
    const params = {
      pid: epayPid(),
      type: channel || 'alipay',
      out_trade_no: String(order.order_no),
      notify_url: epayNotifyUrl(),
      return_url: epayReturnUrl(),
      name,
      money: (toInt(order.amount_cents, 0) / 100).toFixed(2),
    };
    params.sign = epaySign(params, epayKey());
    params.sign_type = 'MD5';
    const qs = Object.keys(params).map((k) => encodeURIComponent(k) + '=' + encodeURIComponent(params[k])).join('&');
    return epayBaseUrl() + '/submit.php?' + qs;
  }
  /** 主动查单（api.php?act=order）。返回原始 JSON 或 null。 */
  async function epayQueryOrder(orderNo) {
    if (!epayEnabled()) return null;
    const u = epayBaseUrl() + '/api.php?act=order&pid=' + encodeURIComponent(epayPid()) +
      '&key=' + encodeURIComponent(epayKey()) + '&out_trade_no=' + encodeURIComponent(String(orderNo || ''));
    const r = await fetch(u, { method: 'GET' });
    const txt = await r.text();
    try { return JSON.parse(txt); } catch (e) { return null; }
  }
  /** 拿查单结果给订单入账（校验金额；已关闭但实付的订单会自动复活并开通）。 */
  function epayApplyQueryPaid(order, j) {
    if (!order || !j || Number(j.code) !== 1) return false;
    if (Number(j.status) !== 1) return false;
    const moneyCents = yuanToCents(j.money);
    if (moneyCents !== null && moneyCents !== toInt(order.amount_cents, 0)) {
      console.warn('[易支付] 查单金额不符，拒绝入账', order.order_no, j.money, order.amount_cents);
      return false;
    }
    let row = order;
    if (row.status === 'paid') return true;
    if (row.status === 'refunded') return false;
    if (row.status === 'closed') {
      run("UPDATE subscription_orders SET status = 'pending', closed_at = NULL WHERE id = ? AND status = 'closed'", [row.id]);
      row = one("SELECT * FROM subscription_orders WHERE id = ?", [row.id]);
    }
    if (!row || row.status !== 'pending') return false;
    const r = markOrderPaid(row, 'epay', String(j.trade_no || row.order_no), null);
    return !!(r && r.order && r.order.status === 'paid');
  }
  /** 处理易支付异步通知（GET/POST 参数）。成功返回 { ok:true, ... }；失败带 reason。 */
  function epayHandleNotify(params) {
    const q = params || {};
    if (!epayEnabled()) return { ok: false, reason: 'disabled' };
    if (!epayVerify(q)) return { ok: false, reason: 'bad_sign' };
    if (q.pid && String(q.pid) !== epayPid()) return { ok: false, reason: 'bad_pid' };
    if (String(q.trade_status || '') !== 'TRADE_SUCCESS') return { ok: false, reason: 'not_success' };
    const orderNo = String(q.out_trade_no || '').trim();
    if (!orderNo) return { ok: false, reason: 'no_order_no' };
    const order = one("SELECT * FROM subscription_orders WHERE order_no = ?", [orderNo]);
    if (!order) return { ok: false, reason: 'order_not_found', orderNo };
    const moneyCents = yuanToCents(q.money);
    if (moneyCents === null || moneyCents !== toInt(order.amount_cents, 0)) {
      return { ok: false, reason: 'bad_money', orderNo, money: q.money, expected: order.amount_cents };
    }
    if (order.status === 'paid') return { ok: true, already: true, orderNo };
    if (order.status === 'refunded') return { ok: false, reason: 'refunded', orderNo };
    let row = order;
    if (row.status === 'closed') {
      run("UPDATE subscription_orders SET status = 'pending', closed_at = NULL WHERE id = ? AND status = 'closed'", [row.id]);
      row = one("SELECT * FROM subscription_orders WHERE id = ?", [row.id]);
    }
    if (!row || row.status !== 'pending') return { ok: false, reason: 'bad_state', orderNo, status: row ? row.status : '' };
    const r = markOrderPaid(row, 'epay', String(q.trade_no || orderNo), null);
    if (!r || !r.order || r.order.status !== 'paid') return { ok: false, reason: 'mark_failed', orderNo };
    return { ok: true, orderNo, userId: order.user_id };
  }
  /** 主动对账：查最近 pending/closed 的 epay 单，实付未通知的补入账。 */
  async function epayReconcileOrders(opts = {}) {
    if (!epayEnabled()) return { checked: 0, paid: 0 };
    const maxAgeSec = Math.max(60, toInt(opts.maxAgeSec, 86400));
    const since = new Date(Date.now() - maxAgeSec * 1000).toISOString();
    const rows = all(
      "SELECT * FROM subscription_orders WHERE provider = 'epay' AND status IN ('pending','closed') AND created_at >= ? ORDER BY id DESC LIMIT 60",
      [since]
    );
    let checked = 0, paid = 0;
    for (const row of rows) {
      checked++;
      try {
        const j = await epayQueryOrder(row.order_no);
        if (epayApplyQueryPaid(row, j)) paid++;
      } catch (e) {
        console.warn('[易支付] 查单失败', row.order_no, e && e.message);
      }
    }
    if (paid > 0) {
      try { saveDb(); } catch (e) { /* ignore */ }
      console.log(`[易支付] 主动对账补入账 ${paid} 笔（检查 ${checked} 笔）`);
    }
    return { checked, paid };
  }

  function paymentMethods() {
    return {
      sandbox: sandboxAllowed(),
      epay: epayEnabled(),
      wechat: !!(payCfg().wechat && payCfg().wechat.enabled),
      alipay: !!(payCfg().alipay && payCfg().alipay.enabled),
      afdian: !!(payCfg().afdian && payCfg().afdian.enabled),
    };
  }
  /** 是否存在可用支付通道（沙箱 / 果仔支付 / 微信 / 支付宝 / 爱发电 任一开启）。 */
  function anyPaymentEnabled() {
    const m = paymentMethods();
    return !!(m.sandbox || m.epay || m.wechat || m.alipay || m.afdian);
  }
  /** 是否开启「真实」第三方支付通道（沙箱除外）：用于决定下单走真实渠道还是沙箱。 */
  function realPaymentEnabled() {
    const m = paymentMethods();
    return !!(m.epay || m.wechat || m.alipay || m.afdian);
  }
  /** 指定 provider 是否可用：sandbox 走 sandboxAllowed；其余查对应渠道开关（布尔值）。 */
  function providerUsable(provider) {
    const p = String(provider || '').trim().toLowerCase();
    if (p === 'sandbox') return sandboxAllowed();
    const m = paymentMethods();
    return m[p] === true;
  }
  /** 默认 provider：沙箱开启 → sandbox；否则取第一个已开放的真实通道（果仔支付优先）。 */
  function defaultProvider() {
    const m = paymentMethods();
    if (m.sandbox) return 'sandbox';
    if (m.epay) return 'epay';
    if (m.wechat) return 'wechat';
    if (m.alipay) return 'alipay';
    if (m.afdian) return 'afdian';
    return '';
  }
  /** 爱发电（Afdian）众筹支付链接：外部跳转到爱发电项目页完成支付。 */
  function afdianCampaignUrl() {
    const p = payCfg().afdian || {};
    const base = String(p.campaignUrl || p.baseUrl || 'https://www.afdian.com').trim().replace(/\/+$/, '');
    // campaignUrl 已经是完整产品页（https://afdian.com/p/xxxx）时原样用，
    // 不能再拼 campaignId —— 否则会变成 /p/xxx/xxx 打不开。
    try {
      const u = new URL(/^https?:/i.test(base) ? base : 'https://' + base);
      if (u.pathname && u.pathname !== '/') return u.origin + u.pathname.replace(/\/+$/, '');
    } catch { /* 不是合法 URL，走下面的拼接逻辑 */ }
    const id = String(p.campaignId || '').trim();
    const path = id && !/^(https?:)?\/\//i.test(id) ? '/' + id.replace(/^\/+/, '') : '';
    return base + path;
  }
  /** 指定套餐对应的爱发电商品链接（planUrls[code]），没配则回落到通用链接。 */
  function afdianPlanUrl(code) {
    const p = payCfg().afdian || {};
    const map = (p.planUrls && typeof p.planUrls === 'object') ? p.planUrls : {};
    const raw = String(map[code] || p[code + 'Url'] || '').trim();
    if (!raw) return afdianCampaignUrl();
    try {
      const u = new URL(/^https?:/i.test(raw) ? raw : 'https://' + raw);
      return u.origin + u.pathname.replace(/\/+$/, '');
    } catch {
      return raw;
    }
  }

  // ── 爱发电（Afdian）Webhook 通知处理 ─────────────────────────────────
  // 平台在订单状态流转为「交易成功」（status=2）时，向 notifyUrl 推送：
  // { ec, em, data: { type: 'order', order: { out_trade_no, custom_order_id, user_id, plan_id, month, total_amount, status, ... }, sign } }
  // 开发者须尽快返回 ec=200；验签失败可返回 ec!=200 让平台判定失败并重试。
  function afdianWebhookPublicKey() {
    const p = payCfg().afdian || {};
    const k = String(p.webhookPublicKey || process.env.PAYMENT_AFDIAN_WEBHOOK_PUBLIC_KEY || '').trim();
    return k;
  }

  /** Webhook 共享密钥（URL query ?token=）。未配置 RSA 公钥时靠它挡伪造推送。 */
  function afdianWebhookSecret() {
    const p = payCfg().afdian || {};
    return String(p.webhookSecret || process.env.PAYMENT_AFDIAN_WEBHOOK_SECRET || '').trim();
  }

  function afdianVerifySign(order, sign) {
    const pub = afdianWebhookPublicKey();
    const sig = String(sign || '');
    if (!pub || !sig) return false;
    const parts = [order && order.out_trade_no, order && order.user_id, order && order.plan_id, order && order.total_amount];
    const signStr = parts.map((v) => (v === undefined || v === null) ? '' : String(v)).join('');
    try {
      const key = crypto.createPublicKey({ key: pub, format: 'pem', type: 'spki' });
      const verifier = crypto.createVerify('RSA-SHA256');
      verifier.update(signStr, 'utf8');
      return verifier.verify(key, Buffer.from(sig, 'base64'), 'sha256');
    } catch (e) {
      return false;
    }
  }

  /** 爱发电金额字符串（"28.00"）→ 分；格式非法返回 null。 */
  function yuanToCents(v) {
    const s = String(v == null ? '' : v).trim();
    if (!/^\d+(\.\d{1,2})?$/.test(s)) return null;
    const [yuan, frac = ''] = s.split('.');
    return Number(yuan) * 100 + Number((frac + '00').slice(0, 2));
  }

  /**
   * 爱发电订单金额口径（2026-12-29）：
   *   · 正常付款：total_amount = 实付金额；
   *   · 用爱发电「兑换码」核销的订单：total_amount 恒为 "0.00" 且 redeem_id 非空，
   *     订单价值要看 show_amount（原价，如 "38.00"）或 sku_detail[0].price ——
   *     否则 38 元的订单会被记成 0 元：不会自动开通，订单/统计里也显示 ¥0.00。
   * 返回 { paidCents: 实付, faceCents: 原价, valueCents: 判套餐/落库用, viaRedeem }。
   */
  function afdianOrderValue(order) {
    const o = order || {};
    const paid = yuanToCents(o.total_amount);
    const show = yuanToCents(o.show_amount);
    let sku = null;
    try {
      const first = Array.isArray(o.sku_detail) ? o.sku_detail[0] : null;
      if (first) sku = yuanToCents(first.price);
    } catch (e) { sku = null; }
    const redeemId = String(o.redeem_id || '').trim();
    const face = (show !== null && show > 0) ? show : ((sku !== null && sku > 0) ? sku : 0);
    if (paid !== null && paid > 0) {
      return { paidCents: paid, faceCents: Math.max(paid, face), valueCents: paid, viaRedeem: false };
    }
    if (redeemId && face > 0) {
      // 兑换码核销：实付 0，订单价值按兑换码面值（原价）认。
      return { paidCents: paid || 0, faceCents: face, valueCents: face, viaRedeem: true };
    }
    return { paidCents: paid === null ? 0 : paid, faceCents: face, valueCents: paid === null ? 0 : paid, viaRedeem: false };
  }

  // 兑换码生成为纯函数（放外层：自动补发兑换码 / 管理端生成 / 兑换都要用）。
  function newRedeemCode() {
    const seg = () => {
      let s = '';
      for (let i = 0; i < 4; i++) s += CODE_ALPHABET[crypto.randomBytes(1)[0] % CODE_ALPHABET.length];
      return s;
    };
    return `KS-${seg()}-${seg()}-${seg()}-${seg()}`;
  }
  const redeemHash = (plain) => crypto.createHash('sha256').update(String(plain).trim().toUpperCase(), 'utf8').digest('hex');

  function afdianFindPendingOrder(txn, customOrderId) {
    const t = String(txn || '').trim();
    const c = String(customOrderId || '').trim();
    if (!t && !c) return null;
    const keys = [t, c].filter(Boolean);
    for (const key of keys) {
      const rows = all("SELECT * FROM subscription_orders WHERE status = 'pending' AND (provider_txn = ? OR order_no = ?) LIMIT 5", [key, key]);
      for (const r of rows) {
        if (String(r.provider_txn || '') === key || String(r.order_no) === key) return r;
      }
    }
    try {
      const rs = all("SELECT * FROM subscription_orders WHERE status = 'pending' AND provider = 'afdian'");
      for (const r of rs) {
        let m = {};
        try { m = JSON.parse(r.meta || '{}') || {}; } catch { m = {}; }
        if (c && String(m.custom_order_id || '') === c) return r;
        if (t && String(m.custom_order_id || '') === t) return r;
      }
    } catch (e) { /* ignore */ }
    return null;
  }

  // ── 爱发电：实付订单落库 / 自动匹配 / 开通 ──────────────────────────
  // 背景见 initSchema 里 afdian_paid_orders 的注释：项目页付款没有本地订单可挂，
  // 只能靠「备注里的账号」或「用户事后凭订单号认领」把人和钱对上。

  /** 备注里找账号：整串先当用户名/邮箱精确匹配，再按空白/逗号切词逐个试。 */
  function afdianResolveUserByRemark(remark) {
    const raw = String(remark || '').trim();
    if (!raw) return null;
    const tries = [raw];
    raw.split(/[\s,，;；|/:：]+/).forEach((t) => { if (t && !tries.includes(t)) tries.push(t); });
    for (const t of tries) {
      const u = one(
        "SELECT id, username, role FROM users WHERE lower(username) = lower(?) OR lower(email) = lower(?) LIMIT 1",
        [t, t]
      );
      if (u) return u;
    }
    return null;
  }

  // ── 爱发电昵称绑定（2026-12-18 晚）──────────────────────────────────
  // 买家在爱发电付款时，订单留言（remark）里写的一般是**爱发电账号的昵称**，
  // 不是本平台用户名。所以让用户先在客户端「订阅」窗口里把自己的爱发电昵称
  // 绑上（afdian_nick_links），webhook 来时先用 remark 匹配绑定过的昵称；
  // 认到之后 afdianGrantTo 会把爱发电 user_id 也记进 afdian_links，
  // 以后同一爱发电账号再付款（哪怕不写留言）也自动到账。
  function normalizeAfdianNick(s) {
    return String(s || '').trim().replace(/^[@＠]+/, '').toLowerCase().replace(/\s+/g, ' ');
  }

  /** 按「备注里写的爱发电昵称」找本平台账号。 */
  function afdianResolveUserByNick(remark) {
    const raw = String(remark || '').trim();
    if (!raw) return null;
    const tries = [raw];
    raw.split(/[\s,，;；|/:：]+/).forEach((t) => { if (t && !tries.includes(t)) tries.push(t); });
    for (const t of tries) {
      const key = normalizeAfdianNick(t);
      if (!key) continue;
      const link = one("SELECT user_id FROM afdian_nick_links WHERE nickname = ? LIMIT 1", [key]);
      if (link) {
        const u = one("SELECT id, username, role FROM users WHERE id = ?", [toInt(link.user_id, 0)]);
        if (u) return u;
      }
    }
    return null;
  }

  function afdianNickOfUser(userId) {
    const r = one("SELECT nickname, display FROM afdian_nick_links WHERE user_id = ? ORDER BY created_at DESC LIMIT 1", [toInt(userId, 0)]);
    return r || null;
  }

  function afdianLinkOfUser(userId) {
    const r = one("SELECT afdian_user_id FROM afdian_links WHERE user_id = ? ORDER BY created_at DESC LIMIT 1", [toInt(userId, 0)]);
    return r ? String(r.afdian_user_id || '') : '';
  }

  /** 返回 { user, via }：via = linked（爱发电 user_id 已绑定）/ remark（备注=用户名/邮箱）/ nickname（备注=绑定过的爱发电昵称）
   *  / afdian_name（爱发电买家昵称=用户名/邮箱，2026-12-29 新增）。 */
  function afdianResolveUser(afdianUserId, remark, afdianUserName) {
    const aid = String(afdianUserId || '').trim();
    if (aid) {
      const link = one("SELECT user_id FROM afdian_links WHERE afdian_user_id = ?", [aid]);
      if (link) {
        const u = one("SELECT id, username, role FROM users WHERE id = ?", [toInt(link.user_id, 0)]);
        if (u) return { user: u, via: 'linked' };
      }
    }
    const byRemark = afdianResolveUserByRemark(remark);
    if (byRemark) return { user: byRemark, via: 'remark' };
    const byNick = afdianResolveUserByNick(remark);
    if (byNick) return { user: byNick, via: 'nickname' };
    // 2026-12-29：留言为空/没对上时，用爱发电订单里的买家昵称（order.user_name）再试一次：
    // 昵称 = 平台用户名/邮箱，或 = 用户绑定过的爱发电昵称，都算认到人。
    const an = String(afdianUserName || '').trim();
    if (an) {
      const byName2 = afdianResolveUserByRemark(an);
      if (byName2) return { user: byName2, via: 'afdian_name' };
      const byNick2 = afdianResolveUserByNick(an);
      if (byNick2) return { user: byNick2, via: 'nickname' };
    }
    return null;
  }

  /** 已认出账号后，找该用户最近一笔还挂着的爱发电意向单（客户端「去开通」时记的 S… 单）。 */
  function afdianFindUserPendingOrder(userId) {
    return one(
      "SELECT * FROM subscription_orders WHERE user_id = ? AND provider = 'afdian' AND status = 'pending' ORDER BY id DESC LIMIT 1",
      [toInt(userId, 0)]
    );
  }

  /** 金额/标题 → 套餐。先按价格精确命中，再按标题关键词，最后按金额档位兜底。 */
  function afdianPlanFor(amountCents, planTitle) {
    const cents = toInt(amountCents, 0);
    const saleable = all("SELECT * FROM subscription_plans").filter(planSaleable);
    const exact = saleable.find((p) => toInt(p.price_cents, 0) === cents);
    if (exact) return exact;
    const title = String(planTitle || '');
    if (/年|年度|包年|12\s*个?月/.test(title)) {
      const yearly = saleable.find((p) => /year/.test(String(p.code))) || saleable.find((p) => toInt(p.duration_days, 0) >= 300);
      if (yearly) return yearly;
    }
    if (/月|月度|包月/.test(title)) {
      const monthly = saleable.find((p) => /month/.test(String(p.code))) || saleable.find((p) => toInt(p.duration_days, 0) <= 31);
      if (monthly) return monthly;
    }
    const fallback = cents >= 10000
      ? (saleable.find((p) => /year/.test(String(p.code))) || saleable.find((p) => toInt(p.duration_days, 0) >= 300))
      : (saleable.find((p) => /month/.test(String(p.code))) || saleable.find((p) => toInt(p.duration_days, 0) <= 31));
    return fallback || saleable[0] || FALLBACK_PLANS[0];
  }

  /**
   * 自动补发兑换码的准入（2026-12-29）：只有订单价值 ≥ 所选套餐标价才给码。
   * 防止在项目页填 0.01 元、选错低价档位的订单靠「无法自动开通 → 补发兑换码」白嫖。
   * 不满足返回 null。
   */
  function afdianFallbackPlan(valueCents, planTitle) {
    const cents = toInt(valueCents, 0);
    if (cents <= 0) return null;
    const plan = afdianPlanFor(cents, planTitle);
    const price = toInt(plan && plan.price_cents, 0);
    if (price > 0 && cents < price) return null;
    return plan;
  }

  function afdianLink(afdianUserId, userId) {
    const aid = String(afdianUserId || '').trim();
    if (!aid || !userId) return;
    try {
      run("INSERT OR REPLACE INTO afdian_links (afdian_user_id, user_id, created_at) VALUES (?, ?, ?)", [aid, userId, nowIso()]);
    } catch (e) { /* 绑定失败不影响本次开通 */ }
  }

  /**
   * 给某个账号开通一笔爱发电订阅（含本地订单记录）。
   * 幂等由调用方保证（afdian_paid_orders.out_trade_no 主键）。
   */
  function afdianGrantTo(userId, plan, amountCents, txn, remark, afdianUserId) {
    const uid = toInt(userId, 0);
    if (!uid || !plan) return null;
    const planCode = String(plan.code || 'monthly');
    const days = clamp(toInt(plan.duration_days, 30), 1, 36500);
    const ts = nowIso();
    const orderNo = 'AFD-' + String(txn || '').slice(0, 40);
    const meta = JSON.stringify({
      planName: plan.name,
      durationDays: days,
      priceCents: toInt(plan.price_cents, 0),
      afdian: true,
      afdianOrder: String(txn || ''),
      remark: String(remark || '').slice(0, 200),
    });
    let localId = 0;
    const exists = one("SELECT id FROM subscription_orders WHERE order_no = ?", [orderNo]);
    if (exists) {
      localId = toInt(exists.id, 0);
      run("UPDATE subscription_orders SET status = 'paid', paid_at = ?, provider = 'afdian', provider_txn = ? WHERE id = ?",
        [ts, String(txn || ''), localId]);
    } else {
      run(
        "INSERT INTO subscription_orders (order_no, user_id, plan_code, amount_cents, currency, status, provider, provider_txn, created_at, paid_at, meta) " +
        "VALUES (?, ?, ?, ?, 'CNY', 'paid', 'afdian', ?, ?, ?, ?)",
        [orderNo, uid, planCode, toInt(amountCents, 0), String(txn || ''), ts, ts, meta]
      );
      const row = one("SELECT id FROM subscription_orders WHERE order_no = ?", [orderNo]);
      localId = row ? toInt(row.id, 0) : 0;
    }
    const activation = activate(uid, {
      days,
      planCode,
      source: 'afdian',
      sourceId: localId || null,
      eventKind: 'afdian_paid',
      note: `爱发电订单 ¥${(toInt(amountCents, 0) / 100).toFixed(2)}（订单 ${txn || '—'}）`,
    });
    afdianLink(afdianUserId, uid);
    saveDb();
    return { orderId: localId, orderNo, planCode, days, activation };
  }

  function afdianRecordPaid(order, paidCents, status, userId, orderId) {
    const txn = String(order.out_trade_no || '').trim();
    if (!txn) return;
    const ts = nowIso();
    let raw = '';
    try { raw = JSON.stringify(order).slice(0, 4000); } catch { raw = ''; }
    const prev = one("SELECT * FROM afdian_paid_orders WHERE out_trade_no = ?", [txn]);
    if (prev) {
      run("UPDATE afdian_paid_orders SET status = ?, amount_cents = ?, user_id = COALESCE(?, user_id), order_id = COALESCE(?, order_id), claimed_at = ? WHERE out_trade_no = ?",
        [status, toInt(paidCents, 0), userId == null ? null : toInt(userId, 0), orderId == null ? null : toInt(orderId, 0),
          status === 'claimed' ? ts : null, txn]);
      return;
    }
    run(
      "INSERT INTO afdian_paid_orders (out_trade_no, afdian_user_id, plan_title, amount_cents, remark, status, user_id, order_id, created_at, claimed_at, raw) " +
      "VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
      [txn, String(order.user_id || ''), String(order.plan_title || ''), toInt(paidCents, 0),
        String(order.remark || '').slice(0, 300), status,
        userId == null ? null : toInt(userId, 0), orderId == null ? null : toInt(orderId, 0),
        ts, status === 'claimed' ? ts : null, raw]
    );
  }

  // ── 爱发电开放 API：给买家发私信（自动补发兑换码用）┌────────────────────
  // 2026-12-29：自动开通失败（认不到账号）时自动生成 KunClient 兑换码并私信发给买家。
  // 接口：POST {base}/api/open/send-msg，body { user_id, params: JSON字符串, ts, sign }
  //   params = JSON.stringify({ recipient: 买家爱发电 user_id, content: 私信内容 })
  //   sign = md5(token + 'params' + params + 'ts' + ts + 'user_id' + apiUserId)
  // 凭据（爱发电开发者后台 → API Token）放 config.local.json 的 payment.afdian.apiUserId / apiToken，
  // 或环境变量 PAYMENT_AFDIAN_API_USER_ID / PAYMENT_AFDIAN_API_TOKEN。
  function afdianApiConfig() {
    const p = payCfg().afdian || {};
    return {
      userId: String(p.apiUserId || process.env.PAYMENT_AFDIAN_API_USER_ID || '').trim(),
      token: String(p.apiToken || process.env.PAYMENT_AFDIAN_API_TOKEN || '').trim(),
      baseUrl: String(p.apiBase || process.env.PAYMENT_AFDIAN_API_BASE || 'https://afdian.com').trim().replace(/\/+$/, ''),
    };
  }

  /** 给爱发电用户发一条私信；返回 { ok, status, ec, em, unconfigured }。没有 API 凭据时返回 unconfigured。 */
  async function afdianSendPrivateMsg(recipient, content) {
    const api = afdianApiConfig();
    if (!api.userId || !api.token) return { ok: false, unconfigured: true, em: '未配置爱发电 API Token' };
    if (!recipient) return { ok: false, em: '缺少买家爱发电 user_id' };
    const params = JSON.stringify({ recipient: String(recipient), content: String(content || '') });
    const ts = Math.floor(Date.now() / 1000);
    const sign = crypto.createHash('md5')
      .update(api.token + 'params' + params + 'ts' + ts + 'user_id' + api.userId, 'utf8').digest('hex');
    const ctrl = typeof AbortController !== 'undefined' ? new AbortController() : null;
    const timer = ctrl ? setTimeout(() => ctrl.abort(), 6000) : null;
    try {
      const res = await fetch(api.baseUrl + '/api/open/send-msg', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ user_id: api.userId, params, ts, sign }),
        signal: ctrl ? ctrl.signal : undefined,
      });
      const text = await res.text();
      let json = null; try { json = JSON.parse(text); } catch { /* 非 JSON */ }
      const ec = json ? Number(json.ec) : 0;
      if (res.ok && ec === 200) return { ok: true, status: res.status, ec, em: (json && json.em) || 'ok' };
      return { ok: false, status: res.status, ec, em: String((json && (json.em || json.msg)) || text.slice(0, 200)) };
    } catch (e) {
      return { ok: false, em: String((e && e.message) || e) };
    } finally {
      if (timer) clearTimeout(timer);
    }
  }

  /**
   * 自动补发兑换码：爱发电付款已确认但认不到本平台账号（无法自动开通）时，
   * ① 生成一个对应套餐/天数的 KunClient 兑换码（redeem_codes，一次性）；
   * ② 通过爱发电私信把兑换码发给买家（order.user_id）；
   * ③ 把兑换码明文与发送状态记在 afdian_paid_orders 上（控制台「待认领」可见、可复制；
   *    重复推送同一订单时复用已经生成的码，不会重复发码）。
   * 返回 { codeId, code, plan, days, delivery }，delivery = sent | unconfigured | failed。
   */
  /** 同步部分：复用或新建补发兑换码（不发送私信）。返回 { codeId, code, plan, days }。 */
  function afdianEnsureFallbackCodeRow(order, valueCents, txn) {
    const prev = one("SELECT * FROM afdian_paid_orders WHERE out_trade_no = ?", [txn]);
    let plain = prev ? String(prev.redeem_code || '') : '';
    let codeId = prev ? toInt(prev.redeem_code_id, 0) : 0;
    let plan = null;
    let days = 0;
    let reusable = false;
    if (plain && codeId) {
      const cr = one("SELECT * FROM redeem_codes WHERE id = ?", [codeId]);
      if (cr && cr.status === 'active' && toInt(cr.used_count, 0) === 0) {
        reusable = true;
        plan = (cr.plan_code && planRow(cr.plan_code)) || afdianPlanFor(valueCents, order.plan_title);
        days = toInt(cr.duration_days, 0) || clamp(toInt(plan.duration_days, 30), 1, 36500);
        // 2026-12-30：复用已有补发码时，若还没绑定爱发电订单号就补上。
        if (txn && !String(cr.order_no || '').trim()) {
          run("UPDATE redeem_codes SET order_no = ? WHERE id = ?", [String(txn), codeId]);
        }
      }
    }
    if (!reusable) {
      plan = afdianPlanFor(valueCents, order.plan_title);
      days = clamp(toInt(plan.duration_days, 30), 1, 36500);
      plain = newRedeemCode();
      if (one("SELECT id FROM redeem_codes WHERE code_hash = ?", [redeemHash(plain)])) plain = newRedeemCode();
      const note = `爱发电订单 ${txn} 自动补发兑换码（${plan.name} ${days} 天）`;
      // 2026-12-30：创建时直接绑定爱发电订单号（order_no）。
      run(
        "INSERT INTO redeem_codes (code_hash, code_prefix, plan_code, duration_days, status, max_uses, used_count, expires_at, note, created_by, created_at, order_no) VALUES (?, ?, ?, ?, 'active', 1, 0, NULL, ?, NULL, ?, ?)",
        [redeemHash(plain), plain.slice(0, 11), plan.code, days, note, nowIso(), String(txn || '')]
      );
      const codeRow = one("SELECT id FROM redeem_codes WHERE code_hash = ?", [redeemHash(plain)]);
      codeId = codeRow ? toInt(codeRow.id, 0) : 0;
    }
    return { codeId, code: plain, plan, days };
  }

  /** 自动补发兑换码：生成/复用兑换码 + 通过爱发电私信发给买家 + 记录发送状态。 */
  async function afdianEnsureFallbackCode(order, valueCents, txn, opts = {}) {
    const fb = afdianEnsureFallbackCodeRow(order, valueCents, txn);
    const prev = one("SELECT delivery_status, redeem_code FROM afdian_paid_orders WHERE out_trade_no = ?", [txn]);
    // 已经私信成功过：默认不再重发（防止爱发电重复推送 / 定时对账反复骚扰买家）；管理端「重发私信」传 force 才重发。
    if (!opts.force && prev && prev.delivery_status === 'sent' && prev.redeem_code) {
      return { codeId: fb.codeId, code: fb.code, plan: fb.plan, days: fb.days, delivery: 'sent', alreadySent: true };
    }
    const yuan = (toInt(valueCents, 0) / 100).toFixed(2);
    const content = [
      `【KunClient】你支付的爱发电订单 ${txn}（${fb.plan.name} · ${fb.days} 天，¥${yuan}）已确认到账。`,
      `兑换码：${fb.code}`,
      `请打开 KunClient 客户端 →「订阅」→ 在「兑换码」输入框粘贴上面的兑换码，点「兑换」即可开通订阅。`,
    ].join('\n');
    const sent = await afdianSendPrivateMsg(order.user_id, content);
    const delivery = sent.ok ? 'sent' : (sent.unconfigured ? 'unconfigured' : 'failed');
    const bump = sent.unconfigured ? 0 : 1;
    run("UPDATE afdian_paid_orders SET redeem_code_id = ?, redeem_code = ?, delivery_status = ?, delivery_error = ?, delivery_attempts = IFNULL(delivery_attempts, 0) + ? WHERE out_trade_no = ?",
      [fb.codeId || null, fb.code, delivery, sent.ok ? '' : String(sent.em || '').slice(0, 300), bump, txn]);
    addEvent(0, null, 'afdian_fallback_code', { txn, planCode: fb.plan.code, days: fb.days, codePrefix: fb.code.slice(0, 11), delivery });
    return { codeId: fb.codeId, code: fb.code, plan: fb.plan, days: fb.days, delivery };
  }

  /**
   * 2026-12-29：「没自动到账就用兑换码」统一兜底入口 —— 把订单记成待认领（若还没记录），
   * 并在订单价值够套餐价时自动生成/复用兑换码 + 私信发给买家。
   * 所有自动开通失败路径（认不到账号 / 金额对不上原订单 / 开通抛异常）都走这里。
   */
  async function afdianFallbackOrUnclaimed(order, valueCents, txn, reason) {
    const prev = txn ? one("SELECT out_trade_no FROM afdian_paid_orders WHERE out_trade_no = ?", [txn]) : null;
    if (!prev) {
      afdianRecordPaid(order, valueCents, 'unclaimed', null, null);
      saveDb();
    }
    let fallback = null;
    // 只有订单价值 ≥ 套餐标价才补发兑换码（0.01 元这类欠费单不给码，避免白嫖）；不满足就留给管理员。
    if (valueCents > 0 && afdianFallbackPlan(valueCents, order.plan_title)) {
      try { fallback = await afdianEnsureFallbackCode(order, valueCents, txn); }
      catch (e) { console.warn(`[爱发电] 自动补发兑换码失败（${reason || 'fallback'}）:`, e && e.message); }
    }
    return fallback;
  }

  /**
   * 2026-12-29：自动重发没发成功的补发码私信（pending / failed / 后来才配上 Token 的 unconfigured），
   * 最多尝试 8 次，避免无效 Token 时无限刷。
   */
  async function afdianRetryDeliveries(limit = 20) {
    const api = afdianApiConfig();
    if (!api.userId || !api.token) return { tried: 0, sent: 0 };
    let rows = [];
    try {
      rows = all("SELECT * FROM afdian_paid_orders WHERE status = 'unclaimed' AND redeem_code IS NOT NULL AND redeem_code <> '' " +
        "AND IFNULL(delivery_status, '') <> 'sent' AND IFNULL(delivery_attempts, 0) < 8 ORDER BY created_at DESC LIMIT ?",
        [clamp(toInt(limit, 20), 1, 100)]);
    } catch (e) { return { tried: 0, sent: 0 }; }
    let tried = 0, sent = 0;
    for (const rec of rows) {
      const cr = rec.redeem_code_id ? one("SELECT * FROM redeem_codes WHERE id = ?", [rec.redeem_code_id]) : null;
      if (cr && (cr.status !== 'active' || toInt(cr.used_count, 0) >= toInt(cr.max_uses, 1))) continue;
      let o = null; try { o = JSON.parse(rec.raw || 'null'); } catch (e) { o = null; }
      if (!o) continue;
      tried++;
      try {
        const fb = await afdianEnsureFallbackCode(o, toInt(rec.amount_cents, 0), rec.out_trade_no, { force: true });
        if (fb && fb.delivery === 'sent') sent++;
      } catch (e) { /* 单条失败不影响其他 */ }
    }
    if (tried) {
      try { saveDb(); } catch (e) { /* ignore */ }
      if (sent) console.log(`[爱发电] 补发兑换码私信重试：尝试 ${tried} 条，成功 ${sent} 条`);
    }
    return { tried, sent };
  }

  /** 爱发电开放 API：分页查订单（POST /api/open/query-order）。 */
  async function afdianQueryOrdersPage(page) {
    const api = afdianApiConfig();
    if (!api.userId || !api.token) return { ok: false, unconfigured: true, list: [], totalPage: 0, em: '未配置爱发电 API Token' };
    const params = JSON.stringify({ out_trade_no: '', page: clamp(toInt(page, 1), 1, 50) });
    const ts = Math.floor(Date.now() / 1000);
    const sign = crypto.createHash('md5')
      .update(api.token + 'params' + params + 'ts' + ts + 'user_id' + api.userId, 'utf8').digest('hex');
    const ctrl = typeof AbortController !== 'undefined' ? new AbortController() : null;
    const timer = ctrl ? setTimeout(() => ctrl.abort(), 10000) : null;
    try {
      const res = await fetch(api.baseUrl + '/api/open/query-order', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ user_id: api.userId, params, ts, sign }),
        signal: ctrl ? ctrl.signal : undefined,
      });
      const text = await res.text();
      let json = null; try { json = JSON.parse(text); } catch { /* 非 JSON */ }
      const data = (json && json.data) || {};
      const ec = json ? Number(json.ec) : 0;
      if (!res.ok || ec !== 200) return { ok: false, list: [], totalPage: 0, em: String((json && (json.em || json.msg)) || text.slice(0, 200)) };
      return { ok: true, list: Array.isArray(data.list) ? data.list : [], totalPage: toInt(data.total_page, 1) || 1, totalCount: toInt(data.total_count, 0) };
    } catch (e) {
      return { ok: false, list: [], totalPage: 0, em: String((e && e.message) || e) };
    } finally { if (timer) clearTimeout(timer); }
  }

  /** 只把「订阅订单」纳入对账：有方案/商品名或兑换码核销的；纯打赏（无方案、无商品）跳过。 */
  function afdianIsSubscriptionOrder(order) {
    if (!order) return false;
    const title = [order.plan_title || '', ...(Array.isArray(order.sku_detail) ? order.sku_detail.map((s) => (s && s.name) || '') : [])].join(' ').trim();
    if (title) return true;
    return !!order.redeem_id;
  }

  /**
   * 2026-12-29：自动对账补单 —— 爱发电 Webhook 掉线/丢推送时，主动用开放 API 拉最近订单补入账；
   * 没认出账号的照旧自动生成兑换码并私信。后台每 3 分钟跑一次，控制台也有「同步爱发电订单」按钮。
   */
  async function afdianReconcileOrders(opts = {}) {
    const api = afdianApiConfig();
    if (!api.userId || !api.token) return { ok: false, unconfigured: true, checked: 0, processed: 0, skipped: 0, errors: [] };
    const maxAgeSec = toInt(opts.maxAgeSec, 3 * 86400);
    const maxPages = clamp(toInt(opts.maxPages, 3), 1, 10);
    const nowSec = Math.floor(Date.now() / 1000);
    let checked = 0, processed = 0, skipped = 0;
    const errors = [];
    let totalPages = 1;
    for (let page = 1; page <= totalPages && page <= maxPages; page++) {
      const res = await afdianQueryOrdersPage(page);
      if (!res.ok) { errors.push(res.em || 'query-order failed'); break; }
      totalPages = Math.min(toInt(res.totalPage, 1) || 1, maxPages);
      for (const o of res.list) {
        if (!o || Number(o.status) !== 2) continue;
        const txn = String(o.out_trade_no || '').trim();
        if (!txn) continue;
        if (o.create_time && nowSec - toInt(o.create_time, 0) > maxAgeSec) continue;
        if (!afdianIsSubscriptionOrder(o)) continue;
        checked++;
        const seen = one("SELECT * FROM afdian_paid_orders WHERE out_trade_no = ?", [txn]);
        if (seen && (seen.status === 'claimed' || seen.status === 'rejected')) { skipped++; continue; }
        if (seen && seen.redeem_code) {
          // 已补发过兑换码：私信没发出去的交给 afdianRetryDeliveries；这里只在「现在能认出账号」时补核销。
          let oo = null; try { oo = JSON.parse(seen.raw || 'null'); } catch (e) { oo = null; }
          const resolvedNow = afdianResolveUser(seen.afdian_user_id, seen.remark, oo && oo.user_name);
          if (!resolvedNow) { skipped++; continue; }
        }
        try {
          await afdianHandleNotifyVerified(o);
          processed++;
        } catch (e) { errors.push(`${txn}: ${String((e && e.message) || e)}`); }
      }
    }
    if (processed) {
      try { saveDb(); } catch (e) { /* ignore */ }
      console.log(`[爱发电] 自动对账补单：检查 ${checked} 笔，补处理 ${processed} 笔${errors.length ? `，失败 ${errors.length} 笔（${errors.slice(0, 2).join('; ')}）` : ''}`);
    }
    return { ok: errors.length === 0 || processed > 0, checked, processed, skipped, errors };
  }

  /**
   * 一次性修补（2026-12-29，启动时跑，幂等）：修复前因「兑换码核销订单 total_amount=0」卡住的待认领订单，
   * 按 raw payload 用新逻辑重新过一遍 —— 认得出账号的直接补开通；认不到的自动补发兑换码（控制台可见，
   * 买家凭订单号认领或点「重发私信」即可发给他）。只处理 amount_cents>0 且还没有补发码的 unclaimed 订单。
   */
  function afdianRepairUnclaimed() {
    try {
      const rows = all("SELECT * FROM afdian_paid_orders WHERE status = 'unclaimed' AND amount_cents > 0 AND (redeem_code IS NULL OR redeem_code = '')");
      if (!rows.length) return 0;
      let fixed = 0;
      for (const rec of rows) {
        let o = null; try { o = JSON.parse(rec.raw || 'null'); } catch (e) { o = null; }
        if (!o) continue;
        const txn = String(rec.out_trade_no || '');
        const valueCents = toInt(rec.amount_cents, 0);
        const afdianUserId = String(o.user_id || rec.afdian_user_id || '');
        const remark = String(o.remark || rec.remark || '');
        const resolved = afdianResolveUser(afdianUserId, remark, o.user_name);
        if (resolved && resolved.user) {
          const plan = afdianPlanFor(valueCents, rec.plan_title || o.plan_title);
          const pend = afdianFindUserPendingOrder(resolved.user.id);
          let orderId = null;
          if (pend && String(pend.plan_code) === String(plan.code)) {
            if (toInt(pend.amount_cents, 0) !== valueCents) {
              run("UPDATE subscription_orders SET amount_cents = ? WHERE id = ?", [valueCents, pend.id]);
            }
            markOrderPaid(pend, 'afdian', txn, null);
            orderId = pend.id;
          } else {
            const grant = afdianGrantTo(resolved.user.id, plan, valueCents, txn, remark, afdianUserId);
            orderId = grant ? grant.orderId : null;
          }
          run("UPDATE afdian_paid_orders SET status = 'claimed', user_id = ?, order_id = ?, claimed_at = ? WHERE out_trade_no = ?",
            [resolved.user.id, orderId, nowIso(), txn]);
          addEvent(resolved.user.id, null, 'afdian_paid', { txn, planCode: plan.code, amountCents: valueCents, repair: true });
          console.log(`[爱发电] 补认领旧订单 ${txn} → ${resolved.user.username}（${plan.code} ${plan.duration_days}天，¥${(valueCents / 100).toFixed(2)}）`);
          fixed++;
        } else if (afdianFallbackPlan(valueCents, rec.plan_title || o.plan_title)) {
          const fb = afdianEnsureFallbackCodeRow(o, valueCents, txn);
          run("UPDATE afdian_paid_orders SET redeem_code_id = ?, redeem_code = ?, delivery_status = 'pending', delivery_error = '' WHERE out_trade_no = ?",
            [fb.codeId || null, fb.code, txn]);
          addEvent(0, null, 'afdian_fallback_code', { txn, planCode: fb.plan.code, days: fb.days, codePrefix: fb.code.slice(0, 11), delivery: 'pending', repair: true });
          console.log(`[爱发电] 旧待认领订单 ${txn} 已自动补发兑换码 ${fb.code.slice(0, 11)}…（等待私信/认领）`);
          fixed++;
        }
      }
      if (fixed) {
        try { saveDb(); } catch (e) { console.warn('[爱发电] 旧待认领订单修补后落盘失败:', e && e.message); }
        console.log(`[爱发电] 旧待认领订单修补完成：${fixed} 条`);
      }
      return fixed;
    } catch (e) {
      console.warn('[爱发电] 旧待认领订单修补失败:', e && e.message);
      return 0;
    }
  }

  function afdianHandleNotify(body) {
    const b = body || {};
    const data = (b.data && typeof b.data === 'object') ? b.data : null;
    const order = (data && data.order) || b.order || b;
    const typeOk = data ? String(data.type) === 'order' : String(b.type || 'order') === 'order';
    const status = Number((order && order.status) !== undefined ? order.status : 0);
    if (!typeOk || !order || status !== 2) {
      // 非交易成功订单（或结构不认）：视为已确认收到，避免平台重复推送风暴。
      return Promise.resolve({ httpCode: 200, ec: 200, em: 'ok', activated: false });
    }
    const sign = String((data && data.sign) || b.sign || '');
    // 仅在配置了公钥时强制验签（本地/测试未配置 → 跳过，生产在 config.local.json 配置 webhookPublicKey）。
    const pub = afdianWebhookPublicKey();
    if (pub && !afdianVerifySign(order, sign)) {
      // 签名失败：不处理，回 ec!=200 由平台判定失败并重试。
      return Promise.resolve({ httpCode: 200, ec: 400005, em: 'sign validation failed', activated: false });
    }
    return afdianHandleNotifyVerified(order);
  }

  async function afdianHandleNotifyVerified(order) {
    const txn = String(order.out_trade_no || order.custom_order_id || '');
    // 金额口径见 afdianOrderValue：兑换码核销订单 total_amount=0，但 show_amount 是原价（38/128）。
    const amt = afdianOrderValue(order);
    const paidCents = amt.paidCents;
    const valueCents = amt.valueCents;
    const afdianUserId = String(order.user_id || '');
    const remark = String(order.remark || '');
    try {
      // 幂等：同一笔爱发电订单重复推送时直接回 ok，不再开通第二次。
      const seen = txn ? one("SELECT * FROM afdian_paid_orders WHERE out_trade_no = ?", [txn]) : null;
      if (seen && seen.status === 'claimed') {
        return { httpCode: 200, ec: 200, em: 'ok', activated: false, duplicate: true };
      }
      // 管理员已作废（退款/测试单）：重复推送不再复活它。
      if (seen && seen.status === 'rejected') {
        return { httpCode: 200, ec: 200, em: 'ok', activated: false, rejected: true };
      }

      // ① 客户端下过单（本地 pending 订单 + 订单号对得上）：走原有精确路径。
      const row = afdianFindPendingOrder(txn, order.custom_order_id);
      if (row) {
        // 金额校验：爱发电签名不覆盖 custom_order_id，且项目页允许自选金额。
        // 订单价值低于订单应付（欠费/选错档位）不自动开通；但若实付够另一个套餐的价（比如下错档位），
        // 按实付价值补发对应的兑换码，别让付了钱的人白等。
        const expectedCents = Math.max(0, toInt(row.amount_cents, 0));
        if (valueCents <= 0 || valueCents < expectedCents) {
          console.warn(`[爱发电] Webhook 金额不足，未自动开通：orderNo=${row.order_no} expected=${expectedCents} total=${String(order.total_amount)} show=${String(order.show_amount || '')} txn=${txn}`);
          const fb = await afdianFallbackOrUnclaimed(order, valueCents, txn, 'amount_mismatch');
          if (fb) console.log(`[爱发电] 金额对不上原订单 ${row.order_no}，已按实付 ¥${(valueCents / 100).toFixed(2)} 补发兑换码 ${fb.code.slice(0, 11)}…（私信=${fb.delivery}）`);
          return { httpCode: 200, ec: 200, em: 'amount mismatch', activated: false, unclaimed: true };
        }
        // 原订单金额改成实际订单价值（爱发电商品价可能高于套餐标价，或兑换码核销实付 0）。
        if (toInt(row.amount_cents, 0) !== valueCents) {
          run("UPDATE subscription_orders SET amount_cents = ? WHERE id = ?", [valueCents, row.id]);
        }
        // 2026-12-30：这笔订单若之前自动补发过兑换码，现在走原订单开通 → 补发码立刻失效。
        invalidateAfdianFallbackCode(txn, 'order_paid_auto');
        const r = markOrderPaid(row, 'afdian', txn || ('AFD-' + String(row.order_no || '')), null);
        const localId = r && r.order ? toInt(r.order.id, 0) : 0;
        afdianRecordPaid(order, valueCents, 'claimed', row.user_id, localId || null);
        afdianLink(afdianUserId, row.user_id);
        saveDb();
        console.log(`[爱发电] 订单 ${row.order_no} 已确认支付（爱发电单 ${txn}，¥${(valueCents / 100).toFixed(2)}${amt.viaRedeem ? '，兑换码核销' : ''}）`);
        return { httpCode: 200, ec: 200, em: 'ok', activated: true, matched: 'order' };
      }

      // ② 用户直接在爱发电产品页付款（没有本地订单）：靠「已绑定爱发电账号」
      //    或「备注里写了平台用户名/邮箱/已绑定的爱发电昵称」或「爱发电买家昵称就是用户名」自动认人，
      //    认不到就存成待认领，并自动补发兑换码私信给买家（见 afdianFallbackOrUnclaimed）。
      const resolved = afdianResolveUser(afdianUserId, remark, order.user_name);
      const user = resolved ? resolved.user : null;
      if (!user) {
        const fallback = await afdianFallbackOrUnclaimed(order, valueCents, txn, 'no_account');
        console.log(`[爱发电] 收到待认领订单 ${txn}（¥${(valueCents / 100).toFixed(2)}${amt.viaRedeem ? '，兑换码核销' : ''}）remark=${remark || '—'}${fallback ? `；已自动补发兑换码 ${fallback.code.slice(0, 11)}…（私信=${fallback.delivery}）` : ''}`);
        return { httpCode: 200, ec: 200, em: 'ok', activated: false, unclaimed: true };
      }
      if (valueCents <= 0) {
        afdianRecordPaid(order, 0, 'unclaimed', null, null);
        saveDb();
        return { httpCode: 200, ec: 200, em: 'ok', activated: false, unclaimed: true };
      }
      const plan = afdianPlanFor(valueCents, order.plan_title);
      const viaLabel = resolved.via === 'nickname' ? '按爱发电昵称' : resolved.via === 'remark' ? '按备注'
        : resolved.via === 'afdian_name' ? '按爱发电买家昵称' : '按已绑定的爱发电账号';
      // 2026-12-29：之前认不到账号时已补发过兑换码（买家手里可能已经有码）——现在认到账号了：
      // 直接核销那个补发码（同一份权益），不重复开通，也不留下一个还能再兑的码。
      if (seen && seen.redeem_code_id) {
        const fbRow = one("SELECT * FROM redeem_codes WHERE id = ?", [seen.redeem_code_id]);
        if (fbRow && fbRow.status === 'active' && toInt(fbRow.used_count, 0) < toInt(fbRow.max_uses, 1)) {
          const consumed = consumeRedeemCode(fbRow, user.id, {
            source: 'redeem', note: `爱发电订单 ${txn} 自动认领（核销补发码）`, eventKind: 'afdian_paid',
            eventExtra: { txn, viaRedeemCode: true }, orderNo: txn,
          });
          if (consumed) {
            run("UPDATE afdian_paid_orders SET status = 'claimed', user_id = ?, claimed_at = ? WHERE out_trade_no = ?", [user.id, nowIso(), txn]);
            afdianLink(afdianUserId, user.id);
            saveDb();
            console.log(`[爱发电] 自动开通 ${user.username} ← 核销补发兑换码 ${fbRow.code_prefix || ''}（订单 ${txn}，${consumed.days}天）${viaLabel}`);
            return { httpCode: 200, ec: 200, em: 'ok', activated: true, matched: 'account' };
          }
        }
      }
      // 认出账号后：客户端里可能先挂了**同一档位**的爱发电意向单（S…）——直接把原订单补成已支付，
      // 这样「我的订单」里就是原来那笔订单、金额也和实付/面值一致，不再另开 AFD- 新单。
      // 2026-12-30：如果之前自动补发过兑换码但已失效/不能核销，这里马上要自动开通 → 确保补发码已失效。
      invalidateAfdianFallbackCode(txn, 'auto_granted');
      const pend = afdianFindUserPendingOrder(user.id);
      if (pend && String(pend.plan_code) === String(plan.code)) {
        if (toInt(pend.amount_cents, 0) !== valueCents) {
          run("UPDATE subscription_orders SET amount_cents = ? WHERE id = ?", [valueCents, pend.id]);
        }
        markOrderPaid(pend, 'afdian', txn, null);
        afdianRecordPaid(order, valueCents, 'claimed', user.id, pend.id);
        afdianLink(afdianUserId, user.id);
        saveDb();
        console.log(`[爱发电] 自动开通 ${user.username} ← ${plan.code} ${plan.duration_days}天（订单 ${txn}，补齐原订单 ${pend.order_no}）${viaLabel}`);
        return { httpCode: 200, ec: 200, em: 'ok', activated: true, matched: 'account' };
      }
      let grant = null;
      try {
        grant = afdianGrantTo(user.id, plan, valueCents, txn, remark, afdianUserId);
      } catch (e) {
        console.error(`[爱发电] 自动开通异常（订单 ${txn}），转兑换码兜底:`, e && (e.stack || e.message || e));
      }
      if (!grant) {
        const fb = await afdianFallbackOrUnclaimed(order, valueCents, txn, 'grant_failed');
        console.log(`[爱发电] 自动开通失败，订单 ${txn} 已转补发兑换码${fb ? ` ${fb.code.slice(0, 11)}…（私信=${fb.delivery}）` : '（金额不足套餐价，留给管理员）'}`);
        return { httpCode: 200, ec: 200, em: 'ok', activated: false, unclaimed: true };
      }
      afdianRecordPaid(order, valueCents, 'claimed', user.id, grant ? grant.orderId : null);
      saveDb();
      console.log(`[爱发电] 自动开通 ${user.username} ← ${plan.code} ${plan.duration_days}天（订单 ${txn}，¥${(valueCents / 100).toFixed(2)}${amt.viaRedeem ? '，兑换码核销' : ''}）${viaLabel}`);
      return { httpCode: 200, ec: 200, em: 'ok', activated: !!grant, matched: 'account' };
    } catch (e) {
      // 2026-12-29：任何异常都不能让买家「付了钱什么都没拿到」——统一落到「待认领 + 自动补发兑换码私信」。
      console.error(`[爱发电] 处理订单 ${txn} 异常，转补发兑换码兜底:`, e && (e.stack || e.message || e));
      try {
        const fb = await afdianFallbackOrUnclaimed(order, valueCents, txn, 'error');
        if (fb) console.log(`[爱发电] 异常兜底：订单 ${txn} 已生成兑换码 ${fb.code.slice(0, 11)}…（私信=${fb.delivery}）`);
      } catch (e2) { console.error('[爱发电] 异常兜底也失败:', e2 && e2.message); }
      return { httpCode: 200, ec: 200, em: 'ok', activated: false, unclaimed: true };
    }
  }

  function subscriptionEnforced() {
    return subscriptionEnabled() && getSetting('subscription_enforced', subCfg().enforced === false ? '0' : '1') !== '0';
  }
  function trialEnabled() {
    return subscriptionEnforced() && getSetting('subscription_trial_enabled', subCfg().trial_enabled === false ? '0' : '1') !== '0';
  }
  function trialDays() {
    const n = toInt(getSetting('subscription_trial_days', String(subCfg().trial_days ?? 7)), 7);
    return clamp(n, 0, 365);
  }
  function orderTtlMinutes() {
    const n = toInt(payCfg().order_ttl_minutes, ORDER_TTL_DEFAULT_MIN);
    return clamp(n, 1, 180);
  }
  function toolExpireReached() {
    const te = getSetting('tool_expire', '');
    return !!te && new Date(te + 'T23:59:59+08:00') < new Date();
  }

  // 生产环境把沙箱关掉时必须告警：否则「上线后还能白拿订阅」不会被发现。
  if (payCfg().sandbox && isProduction()) {
    console.warn('[订阅] NODE_ENV=production 时已强制禁用沙箱支付（payment.sandbox 忽略）');
  }

  // ── 限流（进程内滑动窗口，与 server.js 既有做法一致）────────────────────
  // 下单：10 次/10 分钟/IP；兑换：10 次/10 分钟/账号；试用/沙箱确认给宽松上限防刷。
  const orderLimiter = makeLimiter(10, 10 * 60 * 1000);
  const redeemLimiter = makeLimiter(10, 10 * 60 * 1000);
  const trialLimiter = makeLimiter(5, 10 * 60 * 1000);
  const payConfirmLimiter = makeLimiter(30, 10 * 60 * 1000);

  // ══════════════════════════════════════════════════════════════════════
  // 建表 / 种子 / 迁移
  // ══════════════════════════════════════════════════════════════════════
  function initSchema() {
    run(`CREATE TABLE IF NOT EXISTS subscription_plans (
      code TEXT PRIMARY KEY,
      name TEXT NOT NULL,
      price_cents INTEGER NOT NULL DEFAULT 0,
      duration_days INTEGER NOT NULL DEFAULT 30,
      badge TEXT DEFAULT '',
      sort INTEGER DEFAULT 0,
      active INTEGER DEFAULT 1,
      created_at TEXT DEFAULT (datetime('now'))
    )`);

    run(`CREATE TABLE IF NOT EXISTS subscriptions (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      user_id INTEGER NOT NULL,
      plan_code TEXT NOT NULL DEFAULT 'monthly',
      status TEXT NOT NULL DEFAULT 'active',
      period_start TEXT,
      period_end TEXT NOT NULL,
      auto_renew INTEGER DEFAULT 0,
      source TEXT DEFAULT 'order',
      source_id INTEGER,
      note TEXT DEFAULT '',
      created_at TEXT,
      updated_at TEXT
    )`);
    run("CREATE INDEX IF NOT EXISTS idx_subscriptions_user ON subscriptions(user_id, period_end)");
    run("CREATE INDEX IF NOT EXISTS idx_subscriptions_status ON subscriptions(status, period_end)");

    run(`CREATE TABLE IF NOT EXISTS subscription_orders (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      order_no TEXT UNIQUE NOT NULL,
      user_id INTEGER NOT NULL,
      plan_code TEXT NOT NULL,
      amount_cents INTEGER NOT NULL DEFAULT 0,
      currency TEXT DEFAULT 'CNY',
      status TEXT NOT NULL DEFAULT 'pending',
      provider TEXT DEFAULT 'sandbox',
      provider_txn TEXT,
      pay_token TEXT UNIQUE,
      pay_token_expires_at TEXT,
      created_at TEXT,
      paid_at TEXT,
      closed_at TEXT,
      meta TEXT
    )`);
    run("CREATE INDEX IF NOT EXISTS idx_sub_orders_user ON subscription_orders(user_id, id DESC)");
    run("CREATE INDEX IF NOT EXISTS idx_sub_orders_status ON subscription_orders(status, created_at)");

    run(`CREATE TABLE IF NOT EXISTS redeem_codes (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      code_hash TEXT UNIQUE NOT NULL,
      code_prefix TEXT DEFAULT '',
      plan_code TEXT,
      duration_days INTEGER DEFAULT 0,
      status TEXT NOT NULL DEFAULT 'active',
      max_uses INTEGER DEFAULT 1,
      used_count INTEGER DEFAULT 0,
      used_by INTEGER,
      used_at TEXT,
      expires_at TEXT,
      note TEXT DEFAULT '',
      created_by INTEGER,
      created_at TEXT
    )`);
    run("CREATE INDEX IF NOT EXISTS idx_redeem_status ON redeem_codes(status, created_at)");
    run("CREATE INDEX IF NOT EXISTS idx_redeem_used_by ON redeem_codes(used_by)");
    // 2026-12-30：兑换码绑定用户与订单号。
    //   order_no      自动补发码所属的爱发电订单号（创建时写入；普通码为空）
    //   used_order_no 核销时绑定的订单号（自动补发码 = 爱发电订单号；普通码 = 核销时生成的 0 元兑换订单号）
    for (const col of ["order_no TEXT DEFAULT ''", "used_order_no TEXT DEFAULT ''"]) {
      try { run(`ALTER TABLE redeem_codes ADD COLUMN ${col}`); } catch (e) { /* 已存在 */ }
    }
    // 「不可发售」标记（2026-11 永久套餐）：0 = 后台可选但**不能售卖**
    // （不进公开列表 / 不能下单 / 不能生成兑换码）。默认 1，存量套餐不受影响。
    try { run("ALTER TABLE subscription_plans ADD COLUMN saleable INTEGER DEFAULT 1"); } catch (e) { /* 已存在 */ }

    run(`CREATE TABLE IF NOT EXISTS subscription_events (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      user_id INTEGER NOT NULL DEFAULT 0,
      actor_id INTEGER,
      kind TEXT NOT NULL,
      detail TEXT DEFAULT '',
      created_at TEXT
    )`);
    run("CREATE INDEX IF NOT EXISTS idx_sub_events_user ON subscription_events(user_id, id DESC)");

    // ── 爱发电实付订单（2026-12-18）────────────────────────────────────
    // 用户直接在爱发电产品页付款时，爱发电**不会**回传我们下单时带的
    // custom_order_id（`?custom_order_id=` 只是跳转参数），所以本地 pending
    // 订单匹配不上。这里把每一笔实付都落库：
    //   status='unclaimed' → 还没认领（备注里没写用户名/金额对不上）
    //   status='claimed'   → 已开通（自动匹配或用户凭订单号认领 / 管理员绑定）
    //   status='rejected'  → 管理员判定无效（退款/测试单）
    // out_trade_no 是爱发电订单号，天然幂等键：重复推送直接命中，不会重复开通。
    run(`CREATE TABLE IF NOT EXISTS afdian_paid_orders (
      out_trade_no TEXT PRIMARY KEY,
      afdian_user_id TEXT DEFAULT '',
      plan_title TEXT DEFAULT '',
      amount_cents INTEGER NOT NULL DEFAULT 0,
      remark TEXT DEFAULT '',
      status TEXT NOT NULL DEFAULT 'unclaimed',
      user_id INTEGER,
      order_id INTEGER,
      created_at TEXT,
      claimed_at TEXT,
      raw TEXT
    )`);
    run("CREATE INDEX IF NOT EXISTS idx_afdian_paid_status ON afdian_paid_orders(status, created_at)");
    // 2026-12-29：自动补发兑换码（无法自动开通时私信发给买家）+ 私信发送状态。
    // ALTER 在已存在的表上补列；重复启动时「duplicate column」被忽略。
    for (const col of ['redeem_code_id INTEGER', 'redeem_code TEXT', 'delivery_status TEXT', 'delivery_error TEXT', 'delivery_attempts INTEGER DEFAULT 0']) {
      try { run(`ALTER TABLE afdian_paid_orders ADD COLUMN ${col}`); } catch (e) { /* 已存在 */ }
    }
    // 2026-12-29 数据修补：旧逻辑把「爱发电兑换码核销」订单（total_amount=0、show_amount=38/128）
    // 记成了 0 元（既不自动开通，后台/订单里还显示 ¥0.00）。这里按落库的原始 payload 重算订单价值，
    // 只补「0 元且还未认领」的订单，不碰已认领 / 已作废的账。
    try {
      const zeroRows = all("SELECT out_trade_no, raw FROM afdian_paid_orders WHERE amount_cents = 0 AND status = 'unclaimed'");
      for (const r of zeroRows) {
        let o = null; try { o = JSON.parse(r.raw || 'null'); } catch (e) { o = null; }
        const v = o ? afdianOrderValue(o) : null;
        if (v && v.valueCents > 0) {
          run("UPDATE afdian_paid_orders SET amount_cents = ? WHERE out_trade_no = ?", [v.valueCents, r.out_trade_no]);
        }
      }
    } catch (e) { /* 修补失败不影响启动 */ }
    // 2026-12-30 数据修补：历史「自动补发兑换码」补上绑定的爱发电订单号；已核销的补上核销订单号。
    try {
      run("UPDATE redeem_codes SET order_no = IFNULL((SELECT p.out_trade_no FROM afdian_paid_orders p WHERE p.redeem_code_id = redeem_codes.id ORDER BY p.created_at DESC LIMIT 1), '') " +
        "WHERE IFNULL(order_no, '') = '' AND EXISTS (SELECT 1 FROM afdian_paid_orders p WHERE p.redeem_code_id = redeem_codes.id)");
      run("UPDATE redeem_codes SET used_order_no = order_no WHERE IFNULL(used_order_no, '') = '' AND status = 'used' AND IFNULL(order_no, '') <> ''");
    } catch (e) { /* 修补失败不影响启动 */ }

    // 爱发电账号 → 本平台账号 的绑定关系。认领一次之后，同一爱发电账号
    // 以后的付款直接自动开通，不用再填订单号。
    run(`CREATE TABLE IF NOT EXISTS afdian_links (
      afdian_user_id TEXT PRIMARY KEY,
      user_id INTEGER NOT NULL,
      created_at TEXT
    )`);

    // 爱发电昵称 → 本平台账号（2026-12-18 晚）。买家在爱发电订单留言里写的
    // 通常是自己的**爱发电昵称**而不是本平台用户名，这里存用户在客户端绑定
    // 的昵称（归一化：trim + 去 @ + 小写 + 合并空白）。一个昵称只能绑一个账号。
    run(`CREATE TABLE IF NOT EXISTS afdian_nick_links (
      nickname TEXT PRIMARY KEY,
      display TEXT NOT NULL DEFAULT '',
      user_id INTEGER NOT NULL,
      created_at TEXT
    )`);
    run("CREATE INDEX IF NOT EXISTS idx_afdian_nick_user ON afdian_nick_links(user_id)");

    try { run("ALTER TABLE users ADD COLUMN trial_used_at TEXT"); } catch (e) { /* 已存在 */ }
  }

  function seedPlans() {
    // 只补不覆盖：管理员在后台改过的价格/上下架，重启后不能被配置文件冲掉。
    const configured = Array.isArray(subCfg().plans) && subCfg().plans.length ? subCfg().plans : FALLBACK_PLANS;
    for (const p of configured) {
      const code = String(p.code || '').trim().toLowerCase();
      if (!/^[a-z0-9_-]{2,32}$/.test(code)) {
        console.warn(`[订阅] 套餐 code 非法，已跳过: ${JSON.stringify(p.code)}`);
        continue;
      }
      run(
        "INSERT OR IGNORE INTO subscription_plans (code, name, price_cents, duration_days, badge, sort, active, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        [code, String(p.name || code), Math.max(0, toInt(p.price_cents, 0)), clamp(toInt(p.duration_days, 30), 1, 36500),
          String(p.badge || ''), toInt(p.sort, 10), p.active === false ? 0 : 1, nowIso()]
      );
    }
    // 兜底：即使配置里漏了，也保证两个标准套餐存在（价格以配置/既有库为准）。
    for (const p of FALLBACK_PLANS) {
      run(
        "INSERT OR IGNORE INTO subscription_plans (code, name, price_cents, duration_days, badge, sort, active, saleable, created_at) VALUES (?, ?, ?, ?, ?, ?, 1, 1, ?)",
        [p.code, p.name, p.price_cents, p.duration_days, p.badge, p.sort, nowIso()]
      );
    }
    // 永久套餐：只补不覆盖（管理员若手动改过名字/天数，重启不覆盖）；
    // active=0 + saleable=0 表示「后台可选、前台不发售」。
    run(
      "INSERT OR IGNORE INTO subscription_plans (code, name, price_cents, duration_days, badge, sort, active, saleable, created_at) VALUES (?, ?, ?, ?, ?, ?, 0, 0, ?)",
      [PERMANENT_PLAN.code, PERMANENT_PLAN.name, PERMANENT_PLAN.price_cents,
        PERMANENT_PLAN.duration_days, PERMANENT_PLAN.badge, PERMANENT_PLAN.sort, nowIso()]
    );
    // 2026-12-29：套餐种子就绪后，把修复前卡住的待认领爱发电订单补处理一遍（幂等，只处理没码/没认领的）。
    try { afdianRepairUnclaimed(); } catch (e) { /* 修补失败不影响启动 */ }
  }

  /** 旧数据迁移：vip_expire_at 仍在有效期内、且没有任何有效订阅 → 建一条 legacy 订阅。 */
  function migrateLegacy() {
    let migrated = 0;
    for (const u of all("SELECT id, username, vip_expire_at FROM users WHERE vip_expire_at IS NOT NULL AND vip_expire_at <> ''")) {
      if (!isVipActive(u.vip_expire_at)) continue;
      if (activeSubRow(u.id)) continue;
      const end = toDate(u.vip_expire_at);
      if (!end) continue;
      run(
        "INSERT INTO subscriptions (user_id, plan_code, status, period_start, period_end, auto_renew, source, source_id, note, created_at, updated_at) VALUES (?, 'legacy', 'active', ?, ?, 0, 'legacy', NULL, ?, ?, ?)",
        [u.id, nowIso(), end.toISOString(), '迁移自旧 VIP 到期时间', nowIso(), nowIso()]
      );
      addEvent(u.id, null, 'legacy_migrate', { vipExpireAt: u.vip_expire_at });
      migrated++;
    }
    if (migrated) {
      saveDb();
      console.log(`[订阅] 已迁移 ${migrated} 个历史 VIP 账号为订阅（source=legacy）`);
    }
    return migrated;
  }

  // ══════════════════════════════════════════════════════════════════════
  // 订阅状态读取 / 变更
  // ══════════════════════════════════════════════════════════════════════
  function activeSubRow(userId) {
    return one(
      "SELECT * FROM subscriptions WHERE user_id = ? AND status IN ('active','trialing') " +
      "AND datetime(period_end) > datetime('now') ORDER BY datetime(period_end) DESC, id DESC LIMIT 1",
      [userId]
    );
  }
  /** 最近一条未撤销的订阅（含已到期），用于「已到期」文案与展示。 */
  function latestLiveSubRow(userId) {
    return one(
      "SELECT * FROM subscriptions WHERE user_id = ? AND status IN ('active','trialing') " +
      "ORDER BY id DESC LIMIT 1",
      [userId]
    );
  }
  function latestSubRow(userId) {
    return one("SELECT * FROM subscriptions WHERE user_id = ? ORDER BY id DESC LIMIT 1", [userId]);
  }
  /** 是否曾经有过付费/人工/卡密/迁移类订阅（trial 不算）。用于试用资格：付过费的不再白送试用。 */
  function everPaidSubscription(userId) {
    return !!one("SELECT id FROM subscriptions WHERE user_id = ? AND source <> 'trial' LIMIT 1", [userId]);
  }

  function planRow(code) {
    return one("SELECT * FROM subscription_plans WHERE code = ?", [String(code || '')]);
  }
  function planNameOf(code) {
    const p = planRow(code);
    return (p && p.name) || SOURCE_PLAN_NAMES[code] || String(code || '订阅');
  }
  /** 是否永久套餐（按天数判定，管理员改过名字也认）。 */
  function isPermanentPlan(p) {
    return !!p && (String(p.code) === PERMANENT_PLAN_CODE || toInt(p.duration_days, 0) >= FOREVER_DAYS);
  }
  /** 是否可售：active=1 且 saleable≠0。永久套餐恒不可售。 */
  function planSaleable(p) {
    if (!p) return false;
    if (isPermanentPlan(p)) return false;
    return toInt(p.active, 1) === 1 && toInt(p.saleable, 1) !== 0;
  }
  function planPublic(p) {
    return {
      code: p.code,
      name: p.name,
      priceCents: toInt(p.price_cents, 0),
      durationDays: toInt(p.duration_days, 30),
      badge: p.badge || '',
      sort: toInt(p.sort, 0),
      permanent: isPermanentPlan(p),
    };
  }
  function planAdmin(p) {
    return Object.assign(planPublic(p), {
      active: toInt(p.active, 1) === 1,
      // saleable 是「能不能卖」，active 是「上不上架」。永久套餐两者都可能是 0，
      // 但真正的判定交给 planSaleable（永久恒 false）。
      saleable: toInt(p.saleable, 1) !== 0,
      forSale: planSaleable(p),
      createdAt: p.created_at || null,
    });
  }

  function subJson(row) {
    if (!row) return null;
    const end = toDate(row.period_end);
    const daysLeft = end ? Math.max(0, Math.ceil((end.getTime() - Date.now()) / DAY_MS)) : 0;
    return {
      status: row.status,
      planCode: row.plan_code,
      planName: planNameOf(row.plan_code),
      periodStart: isoOrNull(row.period_start),
      periodEnd: end ? end.toISOString() : null,
      daysLeft,
      // 永久：到期日在 9999 年（或天数已达上限）。UI 必须显示「永久」而不是「剩 36500 天」。
      permanent: !!end && end.getTime() >= toDate(FOREVER_END_ISO).getTime() - DAY_MS,
      source: row.source || '',
      autoRenew: toInt(row.auto_renew, 0) === 1,
    };
  }

  /**
   * 开通/续期（唯一写订阅入口）。
   * 起点 = max(now, 当前有效订阅到期日)，与文档「续费叠加」一致。
   * 返回 { subscription, row }；不负责 saveDb（调用方统一落盘，减少整库重写次数）。
   */
  function activate(userId, opts = {}) {
    const days = clamp(toInt(opts.days, 0), 0, 36500);
    if (!days) return { subscription: null, row: null, days: 0 };
    const current = activeSubRow(userId);
    const startBase = current ? current.period_end : nowIso();
    const startDate = toDate(startBase) && toDate(startBase).getTime() > Date.now() ? toDate(startBase) : new Date();
    // 永久：不按「从现在 + N 天」算，直接写远期到期日（9999-12-31）。
    // 这样做的好处是所有既有基于日期的判断（过期判定、SQL 比较、旧客户端
    // vip_expire_at）天然成立，不用引入新状态。永久优先于天数。
    const permanent = opts.permanent === true
      || String(opts.planCode || '') === PERMANENT_PLAN_CODE
      || days >= FOREVER_DAYS;
    const endIso = permanent ? FOREVER_END_ISO : new Date(startDate.getTime() + days * DAY_MS).toISOString();
    const planCode = String(opts.planCode || 'monthly');
    const status = opts.status || (current && current.status === 'trialing' && opts.source !== 'trial' ? 'active' : (opts.source === 'trial' ? 'trialing' : 'active'));
    const source = String(opts.source || 'order');
    const sourceId = opts.sourceId != null ? toInt(opts.sourceId, null) : null;
    const note = String(opts.note || '');
    const ts = nowIso();

    let row;
    if (current) {
      run(
        "UPDATE subscriptions SET plan_code = ?, status = ?, period_end = ?, source = ?, source_id = ?, note = ?, updated_at = ? WHERE id = ?",
        [planCode, status, endIso, source, sourceId, note, ts, current.id]
      );
      row = one("SELECT * FROM subscriptions WHERE id = ?", [current.id]);
    } else {
      run(
        "INSERT INTO subscriptions (user_id, plan_code, status, period_start, period_end, auto_renew, source, source_id, note, created_at, updated_at) VALUES (?, ?, ?, ?, ?, 0, ?, ?, ?, ?, ?)",
        [userId, planCode, status, ts, endIso, source, sourceId, note, ts, ts]
      );
      row = latestSubRow(userId);
    }

    // 旧字段回填：登录响应 / 旧控制台 / 旧客户端仍读 users.vip_expire_at。
    // 只延长不缩短（已到期或空则直接覆盖）。
    run(
      "UPDATE users SET vip_expire_at = ?, vip_level = (CASE WHEN vip_level = 'normal' OR vip_level IS NULL THEN 'vip' ELSE vip_level END) " +
      "WHERE id = ? AND (vip_expire_at IS NULL OR vip_expire_at = '' OR datetime(vip_expire_at) < datetime(?))",
      [endIso, userId, endIso]
    );

    addEvent(userId, opts.actorId != null ? toInt(opts.actorId, null) : null, opts.eventKind || 'activate', {
      days, planCode, source, sourceId, note, periodEnd: endIso,
    });
    // 订阅生效 → 自动授予订阅用户角色（管理员 / 开发者保持不变）
    syncSubscriberRole(userId);
    return { subscription: subJson(row), days, permanent };
  }

  /** 撤销权益（管理员；线下退款后调用）。返回被撤销的订阅行。 */
  function revoke(userId, reason, actorId) {
    const row = latestLiveSubRow(userId);
    if (!row) return null;
    run("UPDATE subscriptions SET status = 'canceled', note = ?, updated_at = ? WHERE id = ?",
      [String(reason || '管理员撤销'), nowIso(), row.id]);
    run("UPDATE users SET vip_expire_at = NULL WHERE id = ?", [userId]);
    addEvent(userId, actorId != null ? toInt(actorId, null) : null, 'admin_revoke', {
      subscriptionId: row.id, reason: String(reason || ''),
    });
    // 订阅被撤销 → 没有其他有效权益时自动回落到普通用户
    syncSubscriberRole(userId);
    return row;
  }

  function addEvent(userId, actorId, kind, detail) {
    try {
      run("INSERT INTO subscription_events (user_id, actor_id, kind, detail, created_at) VALUES (?, ?, ?, ?, ?)",
        [toInt(userId, 0), actorId == null ? null : toInt(actorId, null), String(kind),
          typeof detail === 'string' ? detail : JSON.stringify(detail || {}), nowIso()]);
    } catch (e) { console.warn('[订阅] 审计事件写入失败:', e.message); }
  }

  // ══════════════════════════════════════════════════════════════════════
  // 订阅用户角色（2026-12-29）：自动授予 / 自动收回
  // ══════════════════════════════════════════════════════════════════════
  // 规则：
  //   · 有生效订阅（active / trialing 且未到期）或旧 VIP（vip_expire_at）未过期
  //       → 角色为 subscriber（订阅用户）
  //   · 两者都没有 → subscriber 自动回落为 user（普通用户）
  //   · 只维护 user ↔ subscriber：管理员 / 开发者的角色永不被自动改动
  //   · 没有后台定时任务，所以在订阅变更（activate / revoke / set-period）时同步，
  //     并在登录、/profile 轮询、用户列表、启动迁移时做兜底校正（到期自动回落靠这个）
  function hasActiveEntitlement(userId) {
    const uid = toInt(userId, 0);
    if (!uid) return false;
    if (activeSubRow(uid)) return true;
    const u = one("SELECT vip_expire_at FROM users WHERE id = ?", [uid]);
    return !!(u && isVipActive(u.vip_expire_at));
  }

  /** 同步单个用户的订阅用户角色，返回同步后的角色（用户不存在返回 null）。 */
  function syncSubscriberRole(userId) {
    const uid = toInt(userId, 0);
    if (!uid) return null;
    const u = one("SELECT id, role FROM users WHERE id = ?", [uid]);
    if (!u) return null;
    const cur = String(u.role || '').trim().toLowerCase();
    // 管理员 / 开发者不受订阅状态影响，原样返回
    if (cur !== 'user' && cur !== 'subscriber') return cur;
    const want = hasActiveEntitlement(uid) ? 'subscriber' : 'user';
    if (cur !== want) {
      // 带角色条件的更新：避免覆盖同一时刻管理员手工改过的其他角色
      run("UPDATE users SET role = ? WHERE id = ? AND role = ?", [want, uid, cur]);
      saveDb();
    }
    return want;
  }

  /** 全量校正所有普通账号的订阅用户角色（启动 / 用户列表）。返回被改动的账号数。 */
  function reconcileSubscriberRoles() {
    let changed = 0;
    for (const u of all("SELECT id, role FROM users WHERE role IN ('user','subscriber')")) {
      const cur = String(u.role || '').trim().toLowerCase();
      const want = hasActiveEntitlement(u.id) ? 'subscriber' : 'user';
      if (cur !== want) {
        run("UPDATE users SET role = ? WHERE id = ? AND role = ?", [want, u.id, cur]);
        changed++;
      }
    }
    if (changed) saveDb();
    return changed;
  }

  // ══════════════════════════════════════════════════════════════════════
  // 权益裁决（登录 / /profile / /subscription/me 共用）
  // ══════════════════════════════════════════════════════════════════════
  function loadEntitlementUser(user) {
    if (!user) return null;
    if (!user.id) return user;
    // 调用方可能只传了部分列（authMiddleware 的 actor 不含会员字段）——
    // 统一回表取裁决所需的四个字段，避免各处自己补 SELECT 出现口径漂移。
    const fresh = one("SELECT id, username, role, vip_expire_at, vip_level, trial_used_at FROM users WHERE id = ?", [user.id]);
    return fresh || user;
  }

  function entitlementOf(user) {
    const u = loadEntitlementUser(user);
    // 角色随订阅状态自动同步（订阅生效 → subscriber；到期/撤销 → user；管理员/开发者不动）。
    // 放在 entitlementOf 里做兜底：登录 / /profile 轮询 / /subscription/me 都会经过这里，
    // 到期后无需定时任务也能在下次请求时自动回落。
    if (u && u.id) {
      const syncedRole = syncSubscriberRole(u.id);
      if (syncedRole) u.role = syncedRole;
    }
    const serverTime = nowIso();
    const enforced = subscriptionEnforced();
    const staff = isStaff(u && u.role);
    const active = u && u.id ? activeSubRow(u.id) : null;
    const live = active || (u && u.id ? latestLiveSubRow(u.id) : null);
    const legacyVipActive = u ? isVipActive(u.vip_expire_at) : false;
    const legacyPlan = !live && legacyVipActive;
    const hasPaidAccess = !!active || legacyPlan;
    const hadAny = !!live || legacyVipActive;

    const toolExpire = getSetting('tool_expire', '');
    // 订阅制（2026-12-18 恢复）：到期后客户端锁定全部设备与刷机功能。
    // 判定顺序（与客户端 Entitlement::active_at 对齐）：
    //   ① 紧急回滚 subscription_enforced=0 → 一律放行（enforced=false）
    //   ② 工具整体到期 tool_expire → 拒绝（作者侧统一停服口径）
    //   ③ 管理员 / 开发者 → 免订阅
    //   ④ 有效订阅（含试用中）/ 历史 VIP 未过期 → 放行
    //   ⑤ 其余 → 拒绝，并给出到期/未开通的原因
    let licensed = false;
    let reason = '';
    if (!enforced) {
      licensed = true;
    } else if (toolExpireReached()) {
      licensed = false;
      reason = `工具使用期限已到（${toolExpire}），请联系作者续期`;
    } else if (staff || hasPaidAccess) {
      licensed = true;
    } else {
      licensed = false;
      reason = hadAny ? '订阅已到期，续费后继续使用' : '设备与刷机功能需要订阅后使用';
    }

    const subscription = live
      ? subJson(live)
      : legacyPlan
        ? {
            status: 'active', planCode: 'legacy', planName: SOURCE_PLAN_NAMES.legacy,
            periodStart: null, periodEnd: isoOrNull(u.vip_expire_at),
            daysLeft: daysLeftOf(u.vip_expire_at), source: 'legacy', autoRenew: false,
          }
        : null;

    const tEnabled = trialEnabled();
    const tDays = trialDays();
    const tUsed = !!(u && u.trial_used_at);
    // 「已有付费订阅或已用过试用不可再领」：既拦**当前有效**订阅，也拦**曾经付费**过的账号 ——
    // 否则「买过一个月、到期后再领 7 天试用」会变成绕过定价的常规操作（且每号仍只一次）。
    const trialEligible = tEnabled && !tUsed && !hasPaidAccess && !staff
      && !(u && u.id && everPaidSubscription(u.id));

    // 旧字段回填：老客户端 / 老控制台仍读 isVip / vipExpireAt / vipLevel / vipDaysLeft。
    const vipExpireAt = live ? (toDate(live.period_end) ? toDate(live.period_end).toISOString() : null)
      : (legacyPlan ? isoOrNull(u.vip_expire_at) : null);
    const vipDays = live ? subJson(live).daysLeft : (legacyPlan ? daysLeftOf(u.vip_expire_at) : 0);
    const effLevel = u ? effectiveVipLevel(u) : 'normal';
    const vipLevel = hasPaidAccess ? (effLevel === 'normal' ? 'vip' : effLevel) : 'normal';

    return {
      licensed,
      reason,
      // 真实开关：客户端据此决定是否做订阅校验（订阅制下恒为 true）。
      enforced,
      serverTime,
      subscription,
      trial: { enabled: tEnabled, days: tDays, eligible: trialEligible, used: tUsed },
      isStaff: !!staff,
      legacy: {
        vipExpireAt: u ? (u.vip_expire_at || null) : null,
        vipLevel: effLevel,
        vipDaysLeft: u ? daysLeftOf(u.vip_expire_at) : 0,
      },
      // ── 兼容旧调用点的扁平字段（不可删，旧控制台/旧客户端仍在读）──
      paidMode: enforced,
      vipRequired: enforced,
      toolExpire,
      isVip: hasPaidAccess,
      vipExpireAt,
      vipDaysLeft: vipDays,
      vipLevel,
      vipLevelLabel: (VIP_LEVEL_LABEL && VIP_LEVEL_LABEL[vipLevel]) || '',
      vipPermanent: isVipForever ? isVipForever(vipExpireAt) : false,
      role: u ? u.role : 'user',
      isAdmin: !!staff,
    };
  }

  // ══════════════════════════════════════════════════════════════════════
  // 订单 / 支付
  // ══════════════════════════════════════════════════════════════════════
  function newOrderNo() {
    const d = new Date();
    const pad = (n) => String(n).padStart(2, '0');
    const stamp = `${d.getUTCFullYear()}${pad(d.getUTCMonth() + 1)}${pad(d.getUTCDate())}${pad(d.getUTCHours())}${pad(d.getUTCMinutes())}${pad(d.getUTCSeconds())}`;
    return 'S' + stamp + crypto.randomBytes(4).toString('hex').toUpperCase();
  }

  function orderPublic(row) {
    return {
      id: row.id,
      orderNo: row.order_no,
      planCode: row.plan_code,
      planName: planNameOf(row.plan_code),
      amountCents: toInt(row.amount_cents, 0),
      currency: row.currency || 'CNY',
      status: row.status,
      provider: row.provider || '',
      createdAt: isoOrNull(row.created_at),
      paidAt: isoOrNull(row.paid_at),
      closedAt: isoOrNull(row.closed_at),
      expiresAt: isoOrNull(row.pay_token_expires_at),
    };
  }

  function closeExpiredOrders() {
    // 惰性关闭：没有后台定时任务，读订单/支付页时顺手把超时的关掉即可。
    try {
      run("UPDATE subscription_orders SET status = 'closed', closed_at = ? WHERE status = 'pending' AND " +
        "pay_token_expires_at IS NOT NULL AND datetime(pay_token_expires_at) < datetime('now')", [nowIso()]);
      if (typeof db().getRowsModified === 'function' && db().getRowsModified() > 0) saveDb();
    } catch (e) { /* 表未就绪/并发关闭都无所谓 */ }
  }

  function orderByToken(token) {
    return one("SELECT * FROM subscription_orders WHERE pay_token = ?", [String(token || '')]);
  }

  /** 支付成功后的唯一落库路径：幂等由调用方先校验 status=pending。 */
  function markOrderPaid(order, provider, txn, actorId) {
    const ts = nowIso();
    const meta = (() => { try { return JSON.parse(order.meta || '{}') || {}; } catch { return {}; } })();
    const plan = planRow(order.plan_code);
    const days = clamp(toInt(meta.durationDays, plan ? plan.duration_days : 30), 0, 36500);
    run("UPDATE subscription_orders SET status = 'paid', provider = ?, provider_txn = ?, paid_at = ? WHERE id = ? AND status = 'pending'",
      [provider, txn || null, ts, order.id]);
    const fresh = one("SELECT * FROM subscription_orders WHERE id = ?", [order.id]);
    if (!fresh || fresh.status !== 'paid') return { order: fresh, activation: null };
    const activation = activate(order.user_id, {
      days,
      planCode: order.plan_code,
      source: 'order',
      sourceId: order.id,
      actorId,
      eventKind: 'order_paid',
      note: `订单 ${order.order_no} 支付成功（${provider}）`,
    });
    addEvent(order.user_id, null, 'order_paid', {
      orderId: order.id, orderNo: order.order_no, amountCents: toInt(order.amount_cents, 0), provider,
    });
    saveDb();
    return { order: fresh, activation };
  }

  /**
   * 核销一个兑换码（原子占用 + 开通订阅）：/redeem、爱发电订单认领/人工绑定共用。
   * 条件更新保证并发/重复提交不会重复发放。成功返回 { days, activation, orderNo }；失败（被别人用了）返回 null。
   *
   * 2026-12-30：核销时直接把「用户 + 订单号」绑定到兑换码：
   *   · 自动补发码（order_no = 爱发电订单号）：used_order_no 绑定该爱发电订单号；
   *   · 普通兑换码：生成一笔 0 元「兑换码开通」订单（subscription_orders.provider='redeem'），
   *     used_order_no 绑定这笔新订单号，用户「我的订单」/ 后台订单列表都能对上。
   */
  function consumeRedeemCode(codeRow, userId, opts = {}) {
    if (!codeRow) return null;
    const uid = toInt(userId, 0);
    const plan = codeRow.plan_code ? planRow(codeRow.plan_code) : null;
    const days = clamp(
      toInt(codeRow.duration_days, 0) || (plan ? toInt(plan.duration_days, 0) : 0),
      1, 36500
    );
    const prevUses = toInt(codeRow.used_count, 0);
    const nextUses = prevUses + 1;
    const nowUsed = nextUses >= toInt(codeRow.max_uses, 1);
    const ts = nowIso();
    // 绑定的订单号：优先调用方传入（爱发电核销路径），其次兑换码上已绑定的（自动补发码），
    // 最后兼容旧数据从 afdian_paid_orders 反查。
    let boundOrderNo = String(opts.orderNo || '').trim() || String(codeRow.order_no || '').trim();
    if (!boundOrderNo) {
      try {
        const af = one("SELECT out_trade_no FROM afdian_paid_orders WHERE redeem_code_id = ? ORDER BY created_at DESC LIMIT 1", [codeRow.id]);
        if (af && af.out_trade_no) boundOrderNo = String(af.out_trade_no);
      } catch (e) { /* 没有关联订单：走普通码 */ }
    }
    let usedOrderNo = boundOrderNo;
    let localOrderNo = '';
    if (!usedOrderNo) {
      // 普通兑换码：先定好订单号，核销成功后再写订单（失败/并发抢码不会留下孤儿订单）。
      localOrderNo = newOrderNo();
      usedOrderNo = localOrderNo;
    }
    run(
      "UPDATE redeem_codes SET used_count = ?, status = ?, used_by = ?, used_at = ?, used_order_no = ?, " +
      "order_no = CASE WHEN IFNULL(order_no, '') = '' AND ? <> '' THEN ? ELSE order_no END " +
      "WHERE id = ? AND status = 'active' AND used_count = ?",
      [nextUses, nowUsed ? 'used' : 'active', uid, ts, usedOrderNo || '', boundOrderNo, boundOrderNo, codeRow.id, prevUses]
    );
    const check = one("SELECT * FROM redeem_codes WHERE id = ?", [codeRow.id]);
    if (!check || toInt(check.used_count, 0) !== nextUses) return null;
    if (localOrderNo) {
      try {
        run(
          "INSERT INTO subscription_orders (order_no, user_id, plan_code, amount_cents, currency, status, provider, provider_txn, created_at, paid_at, meta) VALUES (?, ?, ?, 0, 'CNY', 'paid', 'redeem', ?, ?, ?, ?)",
          [localOrderNo, uid, codeRow.plan_code || 'redeem', 'CODE-' + codeRow.id, ts, ts,
            JSON.stringify({ codeId: codeRow.id, codePrefix: codeRow.code_prefix || '', durationDays: days, note: opts.note || '' })]
        );
      } catch (e) {
        console.warn('[订阅] 生成兑换码订单失败（不影响核销）:', e && e.message);
        try { run("UPDATE redeem_codes SET used_order_no = '' WHERE id = ? AND used_order_no = ?", [codeRow.id, localOrderNo]); } catch (e2) { /* ignore */ }
        usedOrderNo = '';
      }
    }
    const activation = activate(uid, {
      days,
      planCode: codeRow.plan_code || 'redeem',
      source: opts.source || 'redeem',
      sourceId: codeRow.id,
      eventKind: opts.eventKind || 'redeem',
      note: opts.note || `兑换码 ${codeRow.code_prefix || ''}`,
    });
    addEvent(uid, null, opts.eventKind || 'redeem', Object.assign(
      { codeId: codeRow.id, codePrefix: codeRow.code_prefix, days, orderNo: usedOrderNo || '' },
      opts.eventExtra || {}
    ));
    return { days, activation, orderNo: usedOrderNo || '' };
  }

  /**
   * 2026-12-30：「如果自动赋予了兑换码就为失效」——
   * 爱发电订单已通过别的路径开通（自动认人 / 匹配本地订单 / 用户凭订单号认领 / 管理员绑定）或被作废时，
   * 这笔订单自动补发的兑换码立即置为 disabled（失效），避免同一笔付款拿到两份权益。
   * 返回被停用的兑换码 id（没停用返回 0）。
   */
  function invalidateAfdianFallbackCode(txn, reason) {
    const t = String(txn || '').trim();
    if (!t) return 0;
    try {
      const rec = one("SELECT redeem_code_id FROM afdian_paid_orders WHERE out_trade_no = ?", [t]);
      const codeId = rec ? toInt(rec.redeem_code_id, 0) : 0;
      if (!codeId) return 0;
      const cr = one("SELECT id, code_prefix, status FROM redeem_codes WHERE id = ?", [codeId]);
      if (!cr || cr.status !== 'active') return 0;
      run("UPDATE redeem_codes SET status = 'disabled' WHERE id = ? AND status = 'active'", [codeId]);
      addEvent(0, null, 'afdian_fallback_code_invalidated', {
        txn: t, codeId, codePrefix: cr.code_prefix || '', reason: reason || '',
      });
      return codeId;
    } catch (e) { return 0; }
  }

  /** 该兑换码若来自「爱发电订单自动补发」，兑换/认领后把那笔爱发电订单标成已认领（不再出现在待认领里）。 */
  function afdianSettleByRedeemCode(codeId, userId) {
    try {
      const af = one("SELECT out_trade_no FROM afdian_paid_orders WHERE redeem_code_id = ? AND status = 'unclaimed'", [toInt(codeId, 0)]);
      if (!af) return null;
      const ts = nowIso();
      run("UPDATE afdian_paid_orders SET status = 'claimed', user_id = ?, claimed_at = ? WHERE out_trade_no = ?",
        [toInt(userId, 0), ts, af.out_trade_no]);
      // 兑换码侧也绑定同一订单号（旧数据 used_order_no 为空时补上）。
      try {
        run("UPDATE redeem_codes SET used_order_no = ? WHERE id = ? AND IFNULL(used_order_no, '') = ''",
          [af.out_trade_no, toInt(codeId, 0)]);
      } catch (e) { /* ignore */ }
      addEvent(toInt(userId, 0), null, 'afdian_claim_by_code', { txn: af.out_trade_no, codeId: toInt(codeId, 0), orderNo: af.out_trade_no });
      return af.out_trade_no;
    } catch (e) { return null; }
  }

  // ══════════════════════════════════════════════════════════════════════
  // 管理端辅助：统计
  // ══════════════════════════════════════════════════════════════════════
  function statsSummary() {
    const cnt = (sql, params = []) => {
      const r = db().exec(sql, params);
      return r.length && r[0].values.length ? toInt(r[0].values[0][0], 0) : 0;
    };
    const activeSubscriptions = cnt(
      "SELECT COUNT(*) FROM subscriptions WHERE status IN ('active','trialing') AND datetime(period_end) > datetime('now')");
    const trialing = cnt(
      "SELECT COUNT(*) FROM subscriptions WHERE status = 'trialing' AND datetime(period_end) > datetime('now')");
    const expiring7d = cnt(
      "SELECT COUNT(*) FROM subscriptions WHERE status IN ('active','trialing') AND datetime(period_end) > datetime('now') " +
      "AND datetime(period_end) <= datetime('now', '+7 days')");
    const revenue30d = cnt(
      "SELECT COALESCE(SUM(amount_cents),0) FROM subscription_orders WHERE status = 'paid' AND " +
      "paid_at IS NOT NULL AND datetime(paid_at) > datetime('now', '-30 days')");
    const revenueTotal = cnt(
      "SELECT COALESCE(SUM(amount_cents),0) FROM subscription_orders WHERE status = 'paid'");
    const paidOrders = cnt("SELECT COUNT(*) FROM subscription_orders WHERE status = 'paid'");
    const pendingOrders = cnt("SELECT COUNT(*) FROM subscription_orders WHERE status = 'pending'");
    return {
      activeSubscriptions,
      trialSubscriptions: trialing,
      subscriptionsExpiring7d: expiring7d,
      subscriptionRevenue30dCents: revenue30d,
      subscriptionRevenueTotalCents: revenueTotal,
      paidSubscriptionOrders: paidOrders,
      pendingSubscriptionOrders: pendingOrders,
      subscriptionEnforced: subscriptionEnforced(),
      systemEnabled: subscriptionEnabled(),
      trialEnabled: trialEnabled(),
      trialDays: trialDays(),
      sandbox: sandboxAllowed(),
      paymentEnabled: anyPaymentEnabled(),
      paymentMethods: paymentMethods(),
    };
  }

  // ══════════════════════════════════════════════════════════════════════
  // 路由
  // ══════════════════════════════════════════════════════════════════════
  function registerRoutes(app) {
    // ── 用户端：套餐列表（公开，不鉴权、不签名）──────────────────────────
    app.get('/api/v2/subscription/plans', (req, res) => {
      // 只下发**可售**套餐：永久套餐（active=0 / saleable=0）永远不进这里，
      // 这就是「增加永久但是不发售」的实现点。
      const afdianOn = paymentMethods().afdian;
      const plans = all("SELECT * FROM subscription_plans ORDER BY sort ASC, code ASC")
        .filter(planSaleable)
        .map(planPublic)
        .filter((p) => p.durationDays > 0)
        .map((p) => Object.assign(p, { afdianUrl: afdianOn ? afdianPlanUrl(p.code) : '' }));
      res.json({
        success: true,
        data: plans,
        meta: {
          sandbox: sandboxAllowed(),
          paymentMethods: paymentMethods(),
          epayChannels: paymentMethods().epay ? epayChannels() : [],
          // 客户端「去爱发电开通」按钮兜底链接；按套餐跳转见 data[].afdianUrl。
          afdianUrl: afdianOn ? afdianCampaignUrl() : '',
          enforced: subscriptionEnforced(),
        },
      });
    });

    // ── 用户端：我的权益（登录响应 / /profile / 这里共用 entitlementOf）──
    app.get('/api/v2/subscription/me', authMiddleware, (req, res) => {
      const user = one("SELECT * FROM users WHERE id = ?", [req.user.userId]);
      if (!user) return res.status(404).json({ success: false, message: '用户不存在' });
      res.json({ success: true, data: entitlementOf(user) });
    });

    // ── 用户端：我的订单 ─────────────────────────────────────────────────
    app.get('/api/v2/subscription/orders', authMiddleware, (req, res) => {
      closeExpiredOrders();
      const limit = clamp(toInt(req.query.limit, 20), 1, 100);
      const rows = all(
        "SELECT * FROM subscription_orders WHERE user_id = ? ORDER BY id DESC LIMIT ?",
        [req.user.userId, limit]
      );
      res.json({ success: true, data: rows.map(orderPublic) });
    });

    app.get('/api/v2/subscription/orders/:id', authMiddleware, (req, res) => {
      closeExpiredOrders();
      const id = toInt(req.params.id, 0);
      const row = one("SELECT * FROM subscription_orders WHERE id = ? AND user_id = ?", [id, req.user.userId]);
      if (!row) return res.status(404).json({ success: false, code: 'ORDER_NOT_FOUND', message: '订单不存在' });
      const out = orderPublic(row);
      if (row.status === 'closed') out.code = 'ORDER_EXPIRED';
      res.json({ success: true, data: out });
    });

    // ── 用户端：创建订单（金额服务端算）──────────────────────────────────
    app.post('/api/v2/subscription/orders', authMiddleware, (req, res) => {
      if (!orderLimiter(clientIpOf(req))) return rateLimited(res, 600);
      if (!subscriptionEnabled() || !subscriptionEnforced()) {
        return res.status(503).json({ success: false, code: 'PAYMENT_DISABLED', message: '订阅系统当前未启用' });
      }
      const pmNow = paymentMethods();
      const realEnabledNow = !!(pmNow.epay || pmNow.wechat || pmNow.alipay || pmNow.afdian);
      if (!pmNow.sandbox && !realEnabledNow) {
        // 沙箱未开且所有真实通道都未开放 → 直接拒绝下单。
        return res.status(503).json({ success: false, code: 'PAYMENT_DISABLED', message: '支付通道暂未开放，请联系管理员线下开通' });
      }
      const provider = String(req.body.provider || req.body.payProvider || '').trim().toLowerCase();
      const effectiveProvider = provider || defaultProvider();
      if (!providerUsable(effectiveProvider)) {
        // 沙箱未开且未指定渠道 → defaultProvider 会落到已开放的真实通道；
        // 这里兜底拦截「指定了未开放渠道 / 沙箱关闭未开通任何真实通道」。
        return res.status(503).json({ success: false, code: 'PAYMENT_DISABLED', message: '支付通道未启用（沙箱已关闭 / 所选渠道未开放）' });
      }
      const planCode = String(req.body.planCode || req.body.plan_code || '').trim().toLowerCase();
      const plan = planRow(planCode);
      if (!plan) {
        return res.status(404).json({ success: false, code: 'PLAN_NOT_FOUND', message: '套餐不存在' });
      }
      // 永久套餐 saleable=0：它只能由管理员人工开通，**任何用户都不能下单**。
      if (!planSaleable(plan)) {
        return res.status(404).json({ success: false, code: 'PLAN_NOT_ON_SALE', message: '该套餐暂不发售' });
      }
      closeExpiredOrders();
      const ts = nowIso();
      const expiresAt = new Date(Date.now() + orderTtlMinutes() * 60 * 1000).toISOString();
      const payToken = crypto.randomBytes(32).toString('hex');
      const orderNo = newOrderNo();
      const meta = JSON.stringify({
        planName: plan.name,
        durationDays: toInt(plan.duration_days, 30),
        priceCents: toInt(plan.price_cents, 0),
        custom_order_id: orderNo,
      });
      run(
        "INSERT INTO subscription_orders (order_no, user_id, plan_code, amount_cents, currency, status, provider, pay_token, pay_token_expires_at, created_at, meta) VALUES (?, ?, ?, ?, ?, 'pending', ?, ?, ?, ?, ?)",
        [orderNo, req.user.userId, planCode, toInt(plan.price_cents, 0), payCfg().currency || 'CNY', effectiveProvider, payToken, expiresAt, ts, meta]
      );
      const row = one("SELECT * FROM subscription_orders WHERE order_no = ?", [orderNo]);
      saveDb();
      res.json({
        success: true,
        message: '订单已创建，请完成支付',
        data: Object.assign(orderPublic(row), { payUrl: `${cfg.publicUrl}/pay/${payToken}` }),
      });
    });

    // ── 用户端：兑换码 ──────────────────────────────────────────────────
    app.post('/api/v2/subscription/redeem', authMiddleware, (req, res) => {
      if (!redeemLimiter('u:' + req.user.userId)) {
        return res.status(429).json({ success: false, code: 'RATE_LIMITED', message: '兑换操作过于频繁，请稍后再试' });
      }
      const raw = String(req.body.code || '').trim().toUpperCase();
      if (!raw) return res.status(400).json({ success: false, code: 'CODE_INVALID', message: '请输入兑换码' });
      const hash = crypto.createHash('sha256').update(raw, 'utf8').digest('hex');
      const row = one("SELECT * FROM redeem_codes WHERE code_hash = ?", [hash]);
      if (!row) return res.status(404).json({ success: false, code: 'CODE_INVALID', message: '兑换码无效' });
      if (row.status === 'disabled') return res.status(403).json({ success: false, code: 'CODE_DISABLED', message: '兑换码已被停用' });
      if (row.status === 'used' || toInt(row.used_count, 0) >= toInt(row.max_uses, 1)) {
        return res.status(409).json({ success: false, code: 'CODE_USED', message: '兑换码已被使用' });
      }
      if (row.expires_at && toDate(row.expires_at) && toDate(row.expires_at).getTime() < Date.now()) {
        return res.status(400).json({ success: false, code: 'CODE_INVALID', message: '兑换码已过期' });
      }

      const consumed = consumeRedeemCode(row, req.user.userId, { note: `兑换码 ${row.code_prefix || ''}` });
      if (!consumed) {
        return res.status(409).json({ success: false, code: 'CODE_USED', message: '兑换码已被使用' });
      }
      const { days, activation } = consumed;
      // 如果是某笔爱发电订单自动补发的兑换码：兑换成功就把那笔订单标成已认领。
      afdianSettleByRedeemCode(row.id, req.user.userId);
      saveDb();
      const fresh = one("SELECT * FROM users WHERE id = ?", [req.user.userId]);
      res.json({
        success: true,
        message: `兑换成功，已增加 ${days} 天订阅`,
        data: Object.assign({ days, planCode: row.plan_code || 'redeem', orderNo: consumed.orderNo || '' }, activation, {
          entitlement: entitlementOf(fresh),
        }),
      });
    });

    // ── 用户端：领取试用（每账号一次）────────────────────────────────────
    app.post('/api/v2/subscription/trial', authMiddleware, (req, res) => {
      if (!trialLimiter(clientIpOf(req))) return rateLimited(res, 600);
      if (!trialEnabled()) {
        return res.status(403).json({ success: false, code: 'TRIAL_NOT_ELIGIBLE', message: '当前暂不开放试用' });
      }
      const user = one("SELECT * FROM users WHERE id = ?", [req.user.userId]);
      if (!user) return res.status(404).json({ success: false, message: '用户不存在' });
      if (user.trial_used_at) {
        return res.status(409).json({ success: false, code: 'TRIAL_ALREADY_USED', message: '试用已领取过，每个账号仅限一次' });
      }
      const days = trialDays();
      if (days <= 0) return res.status(403).json({ success: false, code: 'TRIAL_NOT_ELIGIBLE', message: '试用天数未配置' });
      if (activeSubRow(user.id) || isVipActive(user.vip_expire_at) || everPaidSubscription(user.id)) {
        return res.status(409).json({ success: false, code: 'TRIAL_NOT_ELIGIBLE', message: '已有过付费订阅，不能领取试用' });
      }
      run("UPDATE users SET trial_used_at = ? WHERE id = ? AND trial_used_at IS NULL", [nowIso(), user.id]);
      const applied = one("SELECT trial_used_at FROM users WHERE id = ?", [user.id]);
      if (!applied || !applied.trial_used_at) {
        return res.status(409).json({ success: false, code: 'TRIAL_ALREADY_USED', message: '试用已领取过，每个账号仅限一次' });
      }
      const activation = activate(user.id, {
        days,
        planCode: 'trial',
        source: 'trial',
        status: 'trialing',
        eventKind: 'trial',
        note: `试用 ${days} 天`,
      });
      addEvent(user.id, null, 'trial', { days });
      saveDb();
      const fresh = one("SELECT * FROM users WHERE id = ?", [user.id]);
      res.json({
        success: true,
        message: `已开通 ${days} 天免费试用`,
        data: Object.assign({ days }, activation, { entitlement: entitlementOf(fresh) }),
      });
    });

    // ── 爱发电订单认领（登录用户；凭爱发电订单号把已付的钱挂到自己账号上）──
    // 产品页付款拿不到本地订单号，客户端「我已支付」就靠这里完成开通。
    app.post('/api/v2/subscription/afdian/claim', authMiddleware, (req, res) => {
      if (!redeemLimiter('claim:' + req.user.userId)) {
        return res.status(429).json({ success: false, code: 'RATE_LIMITED', message: '操作过于频繁，请稍后再试' });
      }
      const raw = String(req.body.orderNo || req.body.outTradeNo || req.body.out_trade_no || '').trim();
      if (!raw) return res.status(400).json({ success: false, code: 'ORDER_NO_REQUIRED', message: '请填写爱发电订单号' });
      // 用户可能把整段「订单号：xxxx」粘进来，取最后一段连续字母数字。
      const txn = (raw.match(/[A-Za-z0-9_-]{6,64}/g) || []).pop() || raw;
      const rec = one("SELECT * FROM afdian_paid_orders WHERE out_trade_no = ?", [txn]);
      if (!rec) {
        return res.status(404).json({ success: false, code: 'AFDIAN_ORDER_NOT_FOUND', message: '没找到这笔订单：请确认订单号是否正确，或等 1~2 分钟后再试' });
      }
      if (rec.status === 'rejected') {
        return res.status(409).json({ success: false, code: 'AFDIAN_ORDER_REJECTED', message: '该订单已被标记无效，请联系作者' });
      }
      if (rec.status === 'claimed') {
        if (toInt(rec.user_id, 0) === toInt(req.user.userId, 0)) {
          const me = one("SELECT * FROM users WHERE id = ?", [req.user.userId]);
          return res.json({ success: true, message: '这笔订单已经开通到你的账号', data: { entitlement: entitlementOf(me) } });
        }
        return res.status(409).json({ success: false, code: 'AFDIAN_ORDER_CLAIMED', message: '该订单已被其他账号认领，请联系作者核对' });
      }
      // 未认领 → 按订单价值（实付，或兑换码核销的原价）选套餐并开通
      let cents = toInt(rec.amount_cents, 0);
      if (cents <= 0) {
        // 兼容旧数据：兑换码核销订单以前被记成 0 元，这里用落库的原始 payload 补算一次订单价值。
        try {
          const v = afdianOrderValue(JSON.parse(rec.raw || 'null'));
          if (v && v.valueCents > 0) {
            cents = v.valueCents;
            run("UPDATE afdian_paid_orders SET amount_cents = ? WHERE out_trade_no = ?", [cents, txn]);
          }
        } catch (e) { /* ignore */ }
      }
      if (cents <= 0) {
        return res.status(409).json({ success: false, code: 'AFDIAN_AMOUNT_INVALID', message: '该订单金额异常，请联系作者' });
      }
      const plan = afdianPlanFor(cents, rec.plan_title);
      // 之前「自动开通失败 → 自动补发过兑换码」的订单：直接把这个兑换码核销掉（等价于用户自己兑换），
      // 不会再发一次权益；码已被停用/删掉就退回下面的正常开通。
      const fallbackCodeId = toInt(rec.redeem_code_id, 0);
      if (fallbackCodeId) {
        const codeRow = one("SELECT * FROM redeem_codes WHERE id = ?", [fallbackCodeId]);
        if (codeRow && codeRow.status === 'active' && toInt(codeRow.used_count, 0) < toInt(codeRow.max_uses, 1)) {
          const consumed = consumeRedeemCode(codeRow, req.user.userId, {
            source: 'redeem', note: `爱发电订单 ${txn} 认领`, eventExtra: { txn, claim: true }, orderNo: txn,
          });
          if (consumed) {
            run("UPDATE afdian_paid_orders SET status = 'claimed', user_id = ?, claimed_at = ? WHERE out_trade_no = ? AND status = 'unclaimed'",
              [req.user.userId, nowIso(), txn]);
            saveDb();
            const me = one("SELECT * FROM users WHERE id = ?", [req.user.userId]);
            const cPlanName = planNameOf(codeRow.plan_code || plan.code);
            return res.json({
              success: true,
              message: `认领成功，已开通 ${cPlanName}（${consumed.days} 天）`,
              data: { planName: cPlanName, days: consumed.days, entitlement: entitlementOf(me) },
            });
          }
        }
      }
      const grant = afdianGrantTo(req.user.userId, plan, cents, txn, rec.remark, rec.afdian_user_id);
      // 2026-12-30：订单已按认领路径开通，之前自动补发的兑换码立即失效（防止再被兑换一次）。
      invalidateAfdianFallbackCode(txn, 'user_claim');
      run("UPDATE afdian_paid_orders SET status = 'claimed', amount_cents = ?, user_id = ?, order_id = ?, claimed_at = ? WHERE out_trade_no = ? AND status = 'unclaimed'",
        [cents, req.user.userId, grant ? grant.orderId : null, nowIso(), txn]);
      saveDb();
      const me = one("SELECT * FROM users WHERE id = ?", [req.user.userId]);
      res.json({
        success: true,
        message: `认领成功，已开通 ${plan.name}（${plan.duration_days} 天）`,
        data: { planName: plan.name, days: plan.duration_days, entitlement: entitlementOf(me) },
      });
    });

    // ── 爱发电昵称绑定（登录用户；2026-12-18 晚）─────────────────────────
    // 为什么需要：买家在爱发电付款时，订单留言里写的通常是自己的爱发电昵称，
    // 而不是本平台用户名。绑定昵称后，webhook 会用 remark 匹配这个昵称自动
    // 开通并随手把爱发电 user_id 记进 afdian_links（以后不写留言也能自动到账）。
    app.get('/api/v2/subscription/afdian/link', authMiddleware, (req, res) => {
      const uid = toInt(req.user.userId, 0);
      const nick = afdianNickOfUser(uid);
      res.json({
        success: true,
        data: {
          nickname: nick ? String(nick.display || nick.nickname || '') : '',
          afdianUserId: afdianLinkOfUser(uid),
        },
      });
    });

    app.post('/api/v2/subscription/afdian/link', authMiddleware, (req, res) => {
      if (!redeemLimiter('afdianlink:' + req.user.userId)) {
        return res.status(429).json({ success: false, code: 'RATE_LIMITED', message: '操作过于频繁，请稍后再试' });
      }
      const uid = toInt(req.user.userId, 0);
      const raw = String((req.body && (req.body.nickname || req.body.nick)) || '').trim();
      // 传空 = 解除绑定
      if (!raw) {
        run("DELETE FROM afdian_nick_links WHERE user_id = ?", [uid]);
        saveDb();
        return res.json({ success: true, message: '已解除爱发电昵称绑定', data: { nickname: '' } });
      }
      const display = raw.replace(/^[@＠]+/, '').slice(0, 32);
      if (!display) {
        return res.status(400).json({ success: false, code: 'AFDIAN_NICK_INVALID', message: '请填写你的爱发电昵称' });
      }
      const key = normalizeAfdianNick(raw);
      const exist = one("SELECT * FROM afdian_nick_links WHERE nickname = ?", [key]);
      if (exist && toInt(exist.user_id, 0) !== uid) {
        return res.status(409).json({
          success: false, code: 'AFDIAN_NICK_TAKEN',
          message: `爱发电昵称「${display}」已被其他账号绑定；如果确实是你本人，请联系作者处理`,
        });
      }
      run("DELETE FROM afdian_nick_links WHERE user_id = ?", [uid]);
      run("INSERT OR REPLACE INTO afdian_nick_links (nickname, display, user_id, created_at) VALUES (?, ?, ?, ?)",
        [key, display, uid, nowIso()]);
      addEvent(uid, null, 'afdian_nick_bind', { nickname: display });
      saveDb();
      res.json({
        success: true,
        message: `已绑定爱发电昵称「${display}」：在爱发电付款时留言写这个昵称会自动到账`,
        data: { nickname: display },
      });
    });

    // ── 支付页（公开，token 即凭证；无鉴权、无签名）──────────────────────
    app.get('/pay/:token', (req, res) => {
      closeExpiredOrders();
      const row = orderByToken(req.params.token);
      if (!row) return res.status(404).type('html').send(renderMessagePage('订单不存在', '支付链接无效或已失效，请回到控制台重新下单。'));
      res.type('html').send(renderPayPage(row, { sandbox: sandboxAllowed() }));
    });

    // ── 沙箱确认（公开；仅非生产 + sandbox=true）─────────────────────────
    app.post('/api/v2/pay/:token/sandbox', (req, res) => {
      if (!payConfirmLimiter(clientIpOf(req))) return rateLimited(res, 600);
      if (!sandboxAllowed()) {
        return res.status(403).json({ success: false, code: 'PAYMENT_DISABLED', message: '沙箱支付未启用' });
      }
      closeExpiredOrders();
      const row = orderByToken(req.params.token);
      if (!row) return res.status(404).json({ success: false, code: 'ORDER_NOT_FOUND', message: '订单不存在' });
      if (row.status === 'paid') {
        return res.status(409).json({ success: false, code: 'ORDER_ALREADY_PAID', message: '订单已支付，请勿重复提交' });
      }
      if (row.status !== 'pending' || (row.pay_token_expires_at && !(toDate(row.pay_token_expires_at) > new Date()))) {
        if (row.status === 'pending') run("UPDATE subscription_orders SET status = 'closed', closed_at = ? WHERE id = ?", [nowIso(), row.id]);
        saveDb();
        return res.status(410).json({ success: false, code: 'ORDER_EXPIRED', message: '订单已过期，请重新下单' });
      }
      if (row.provider !== 'sandbox') {
        return res.status(403).json({ success: false, code: 'PAYMENT_DISABLED', message: '该订单不是沙箱订单' });
      }
      const r = markOrderPaid(row, 'sandbox', 'SBOX' + crypto.randomBytes(6).toString('hex').toUpperCase(), null);
      const user = one("SELECT * FROM users WHERE id = ?", [row.user_id]);
      res.json({
        success: true,
        message: '沙箱支付成功，订阅已开通',
        data: {
          order: orderPublic(r.order || row),
          subscription: r.activation ? r.activation.subscription : null,
          entitlement: user ? entitlementOf(user) : null,
        },
      });
    });

    // ── 果仔支付（彩虹易支付 V1）异步通知：GET/POST 均可 ──────────────────
    // 验签 + 商户号 + 金额（必须与订单金额分毫不差）通过才对订单入账；
    // 成功必须回纯文本 success，其他回 fail（平台会重试）。
    const epayNotifyHandler = (req, res) => {
      let result;
      try {
        const src = Object.assign({}, req.query || {}, req.body || {});
        const params = {};
        for (const k of Object.keys(src)) {
          const v = src[k];
          if (typeof v === 'string' || typeof v === 'number' || typeof v === 'boolean') params[k] = String(v);
        }
        result = epayHandleNotify(params);
      } catch (e) {
        console.error('[易支付] 通知处理异常:', e && (e.stack || e.message || e));
        result = { ok: false, reason: 'exception' };
      }
      res.set('Cache-Control', 'no-store');
      if (!result.ok) {
        console.warn('[易支付] 通知未通过:', JSON.stringify(result));
        return res.status(200).type('text/plain').send('fail');
      }
      return res.status(200).type('text/plain').send('success');
    };
    app.get('/api/v2/payment/epay/notify', epayNotifyHandler);
    app.post('/api/v2/payment/epay/notify', epayNotifyHandler);

    // ── 果仔支付同步回跳页（结果以服务端查单/异步通知为准，不信任 URL 参数）──
    app.get('/pay/epay/return', async (req, res) => {
      try {
        const outTradeNo = String(req.query.out_trade_no || '').trim();
        let order = outTradeNo ? one("SELECT * FROM subscription_orders WHERE order_no = ?", [outTradeNo]) : null;
        if (!order) {
          return res.status(404).type('html').send(renderMessagePage('支付结果查询', '没有找到对应的订单，请回到控制台查看订单状态。'));
        }
        if (order.status !== 'paid' && order.provider === 'epay' && epayEnabled()) {
          // 同步回跳时异步通知可能还没到：主动查一次单补入账。
          try {
            const j = await epayQueryOrder(order.order_no);
            epayApplyQueryPaid(order, j);
          } catch (e) { /* 查单失败不阻塞回跳页 */ }
          order = one("SELECT * FROM subscription_orders WHERE order_no = ?", [order.order_no]) || order;
        }
        if (order.status === 'paid') {
          return res.type('html').send(renderMessagePage('支付成功', `订单 ${order.order_no} 已支付成功，订阅已自动开通，可回到控制台或客户端查看。`));
        }
        if (order.status === 'pending') {
          return res.type('html').send(renderMessagePage('支付结果确认中', '如果已经完成付款，通常几秒内会自动到账；请稍后刷新本页，或回到控制台查看订单状态。'));
        }
        return res.type('html').send(renderMessagePage('订单已关闭', '该订单未支付或已过期，请回到控制台重新下单。'));
      } catch (e) {
        console.error('[易支付] 回跳页处理异常:', e && (e.message || e));
        return res.status(200).type('html').send(renderMessagePage('支付结果查询', '支付结果查询失败，请回到控制台查看订单状态。'));
      }
    });

    // ── 支付页轮询订单状态（公开，token 即凭证；只回状态，不泄露其他信息）──
    app.get('/api/v2/pay/:token/status', (req, res) => {
      try { closeExpiredOrders(); } catch (e) { /* ignore */ }
      const row = orderByToken(req.params.token);
      if (!row) return res.status(404).json({ success: false, message: '订单不存在' });
      res.set('Cache-Control', 'no-store');
      res.json({ success: true, data: { status: row.status, provider: row.provider || '', paidAt: isoOrNull(row.paid_at) } });
    });

    // ══════════════════════════════════════════════════════════════════
    // 管理端（Bearer + adminMiddleware；控制台走 v1 重写，不加签名）
    // ══════════════════════════════════════════════════════════════════
    app.get('/api/v2/admin/subscription/stats', authMiddleware, adminMiddleware, (req, res) => {
      res.json({ success: true, data: statsSummary() });
    });

    // 订阅系统总开关（仅开发者）：enforced=0 时全站无需订阅、新订单与试用暂停。
    app.get('/api/v2/admin/subscription/system', authMiddleware, developerMiddleware, (req, res) => {
      res.json({
        success: true,
        data: { systemEnabled: subscriptionEnabled(), enforced: subscriptionEnforced() },
      });
    });

    app.post('/api/v2/admin/subscription/system', authMiddleware, developerMiddleware, (req, res) => {
      const raw = req.body ? req.body.enabled : undefined;
      if (raw === undefined || raw === null || typeof raw === 'object') {
        return res.status(400).json({ success: false, message: '缺少 enabled 参数' });
      }
      const enabled = raw === true || raw === 1 || raw === '1' || raw === 'true';
      if (enabled && !subscriptionEnabled()) {
        return res.status(400).json({ success: false, message: '配置文件已关闭订阅系统，无法在控制台开启' });
      }
      setSetting('subscription_enforced', enabled ? '1' : '0');
      addEvent(0, req.user.userId, 'dev_system_toggle', {
        enabled, actor: (req.actor && req.actor.username) || '',
      });
      saveDb();
      res.json({
        success: true,
        message: enabled ? '订阅系统已启用' : '订阅系统已停用',
        data: { systemEnabled: subscriptionEnabled(), enforced: subscriptionEnforced() },
      });
    });

    app.get('/api/v2/admin/subscription/orders', authMiddleware, adminMiddleware, (req, res) => {
      closeExpiredOrders();
      const where = [];
      const params = [];
      const status = String(req.query.status || '').trim();
      if (status) { where.push('o.status = ?'); params.push(status); }
      const query = String(req.query.query || '').trim();
      if (query) {
        where.push('(o.order_no LIKE ? OR o.plan_code LIKE ? OR u.username LIKE ? OR CAST(o.user_id AS TEXT) = ?)');
        params.push('%' + query + '%', '%' + query + '%', '%' + query + '%', query);
      }
      const sqlWhere = where.length ? ' WHERE ' + where.join(' AND ') : '';
      const limit = clamp(toInt(req.query.limit, 20), 1, 100);
      const page = Math.max(1, toInt(req.query.page, 1));
      const offset = (page - 1) * limit;
      const totalRow = one(
        "SELECT COUNT(*) AS n FROM subscription_orders o LEFT JOIN users u ON u.id = o.user_id" + sqlWhere, params);
      const rows = all(
        "SELECT o.*, u.username FROM subscription_orders o LEFT JOIN users u ON u.id = o.user_id" + sqlWhere +
        " ORDER BY o.id DESC LIMIT ? OFFSET ?", params.concat([limit, offset]));
      res.json({
        success: true,
        data: {
          orders: rows.map((r) => Object.assign(orderPublic(r), { userId: r.user_id, username: r.username || '' })),
          total: toInt(totalRow && totalRow.n, 0),
          page,
          limit,
        },
      });
    });

    // ── 删除订单（2026-11 用户要求：管理员可删订单）──────────────────────
    // 语义与「撤销权益」不同：删订单只清掉这条**账目记录**，不动用户的订阅期。
    // 所以这里刻意不做 activate/revoke —— 想收回权益请用「撤销权益」。
    // 已支付订单允许删除（清理测试单/误操作单），但删前会校验并记审计。
    app.delete('/api/v2/admin/subscription/orders/:id', authMiddleware, adminMiddleware, (req, res) => {
      const id = toInt(req.params.id, 0);
      const row = one("SELECT * FROM subscription_orders WHERE id = ?", [id]);
      if (!row) return res.status(404).json({ success: false, code: 'ORDER_NOT_FOUND', message: '订单不存在' });
      run("DELETE FROM subscription_orders WHERE id = ?", [id]);
      addEvent(row.user_id || 0, req.user.userId, 'admin_order_delete', {
        orderId: id, orderNo: row.order_no, status: row.status,
        amountCents: toInt(row.amount_cents, 0), planCode: row.plan_code || '',
      });
      saveDb();
      res.json({
        success: true,
        message: `已删除订单 ${row.order_no}`,
        data: { id, orderNo: row.order_no, status: row.status, userId: row.user_id },
      });
    });

    // 批量删除订单（后台清理用；最多 100 条）
    app.post('/api/v2/admin/subscription/orders/batch-delete', authMiddleware, adminMiddleware, (req, res) => {
      const rawIds = Array.isArray(req.body && req.body.ids) ? req.body.ids : [];
      const ids = rawIds.map((v) => toInt(v, 0)).filter((v) => v > 0).slice(0, 100);
      if (!ids.length) return res.status(400).json({ success: false, code: 'INVALID_PARAM', message: '请先选择要删除的订单' });
      const ph = ids.map(() => '?').join(',');
      const rows = all(`SELECT id, order_no, status, user_id FROM subscription_orders WHERE id IN (${ph})`, ids);
      if (!rows.length) return res.status(404).json({ success: false, code: 'ORDER_NOT_FOUND', message: '订单不存在' });
      run(`DELETE FROM subscription_orders WHERE id IN (${ph})`, ids);
      for (const r of rows) {
        addEvent(r.user_id || 0, req.user.userId, 'admin_order_delete', {
          orderId: r.id, orderNo: r.order_no, status: r.status, batch: true,
        });
      }
      saveDb();
      res.json({ success: true, message: `已删除 ${rows.length} 条订单`, data: { deleted: rows.length, ids: rows.map((r) => r.id) } });
    });

    // 人工开通/续期（线下收款）：写审计 + 一条 paid/0 元的 admin 订单便于对账。
    app.post('/api/v2/admin/subscription/grant', authMiddleware, adminMiddleware, (req, res) => {
      const body = req.body || {};
      const targetId = toInt(body.userId, 0);
      const username = String(body.username || '').trim();
      const user = targetId > 0
        ? one("SELECT * FROM users WHERE id = ?", [targetId])
        : username ? one("SELECT * FROM users WHERE username = ?", [username]) : null;
      if (!user) return res.status(404).json({ success: false, code: 'USER_NOT_FOUND', message: '用户不存在' });

      const planCode = String(body.planCode || body.plan_code || '').trim().toLowerCase();
      const plan = planCode ? planRow(planCode) : null;
      if (planCode && !plan) return res.status(404).json({ success: false, code: 'PLAN_NOT_FOUND', message: '套餐不存在' });
      // 永久开通：body.permanent=true（或选永久套餐 / 天数给到上限）。
      // 人工开通是永久套餐**唯一**合法的发放方式（它不发售、不出兑换码）。
      const wantsPermanent = body.permanent === true
        || String(body.permanent) === 'true'
        || (!!plan && isPermanentPlan(plan))
        || toInt(body.days, 0) >= FOREVER_DAYS;
      const explicitDays = toInt(body.days, 0);
      const days = wantsPermanent
        ? FOREVER_DAYS
        : clamp(explicitDays > 0 ? explicitDays : (plan ? toInt(plan.duration_days, 0) : 0), 1, 36500);
      if (!days) return res.status(400).json({ success: false, code: 'INVALID_PARAM', message: '请指定套餐或开通天数' });

      const note = String(body.note || '').slice(0, 200);
      const ts = nowIso();
      const orderNo = newOrderNo();
      run(
        "INSERT INTO subscription_orders (order_no, user_id, plan_code, amount_cents, currency, status, provider, provider_txn, created_at, paid_at, meta) VALUES (?, ?, ?, 0, 'CNY', 'paid', 'admin', ?, ?, ?, ?)",
        [orderNo, user.id, planCode || 'admin', 'ADMIN-' + req.user.userId, ts, ts,
          JSON.stringify({ note, actorId: req.user.userId, durationDays: days })]
      );
      const orderRow = one("SELECT * FROM subscription_orders WHERE order_no = ?", [orderNo]);
      const activation = activate(user.id, {
        days,
        permanent: wantsPermanent,
        planCode: wantsPermanent ? PERMANENT_PLAN_CODE : (planCode || 'admin'),
        source: 'admin',
        sourceId: orderRow ? orderRow.id : null,
        actorId: req.user.userId,
        eventKind: 'admin_grant',
        note: note || `管理员 ${req.user.username} 人工开通`,
      });
      addEvent(user.id, req.user.userId, 'admin_grant', { days, planCode: planCode || 'admin', note, orderNo });
      saveDb();
      const fresh = one("SELECT * FROM users WHERE id = ?", [user.id]);
      res.json({
        success: true,
        message: wantsPermanent
          ? `已为 ${user.username} 开通永久订阅`
          : `已为 ${user.username} 开通 ${days} 天订阅`,
        data: { user: { id: user.id, username: user.username }, days, order: orderRow ? orderPublic(orderRow) : null, ...activation, entitlement: entitlementOf(fresh) },
      });
    });

    // ── 管理端：爱发电实付订单（对账 / 绑定 / 作废）──────────────────────
    app.get('/api/v2/admin/subscription/afdian-orders', authMiddleware, adminMiddleware, (req, res) => {
      const status = String(req.query.status || '').trim().toLowerCase();
      const limit = clamp(toInt(req.query.limit, 50), 1, 200);
      const rows = status
        ? all("SELECT * FROM afdian_paid_orders WHERE status = ? ORDER BY created_at DESC LIMIT ?", [status, limit])
        : all("SELECT * FROM afdian_paid_orders ORDER BY created_at DESC LIMIT ?", [limit]);
      const unclaimed = one("SELECT COUNT(*) AS n FROM afdian_paid_orders WHERE status = 'unclaimed'");
      res.json({
        success: true,
        data: rows.map((r) => ({
          outTradeNo: r.out_trade_no,
          afdianUserId: r.afdian_user_id || '',
          planTitle: r.plan_title || '',
          amountCents: toInt(r.amount_cents, 0),
          remark: r.remark || '',
          status: r.status,
          userId: toInt(r.user_id, 0) || null,
          username: r.user_id ? (one("SELECT username FROM users WHERE id = ?", [r.user_id]) || {}).username || '' : '',
          orderId: toInt(r.order_id, 0) || null,
          createdAt: isoOrNull(r.created_at),
          claimedAt: isoOrNull(r.claimed_at),
          // 2026-12-29：自动开通失败时自动补发的兑换码与私信发送状态（sent / unconfigured / failed）
          redeemCode: r.redeem_code || '',
          redeemCodeStatus: r.redeem_code_id ? ((one("SELECT status FROM redeem_codes WHERE id = ?", [r.redeem_code_id]) || {}).status || '') : '',
          deliveryStatus: r.delivery_status || '',
          deliveryError: r.delivery_error || '',
        })),
        meta: { unclaimed: unclaimed ? toInt(unclaimed.n, 0) : 0 },
      });
    });

    // 2026-12-29：手动触发「爱发电订单自动对账补单」（和后台每 3 分钟跑的定时任务同一套逻辑）。
    app.post('/api/v2/admin/subscription/afdian-orders/sync', authMiddleware, adminMiddleware, async (req, res) => {
      try {
        const body = req.body || {};
        const maxAgeSec = clamp(toInt(body.maxAgeSec, 3 * 86400), 3600, 30 * 86400);
        const r = await afdianReconcileOrders({ maxAgeSec });
        if (r.unconfigured) {
          return res.status(409).json({ success: false, code: 'AFDIAN_API_UNCONFIGURED', message: '未配置爱发电 API Token，无法主动同步订单' });
        }
        if (!r.ok && r.errors.length) {
          return res.status(502).json({ success: false, code: 'AFDIAN_SYNC_FAILED', message: `同步失败：${r.errors[0]}`, data: r });
        }
        res.json({
          success: true,
          message: `已同步爱发电订单：检查 ${r.checked} 笔，补处理 ${r.processed} 笔${r.skipped ? `，已处理跳过 ${r.skipped} 笔` : ''}`,
          data: r,
        });
      } catch (e) {
        res.status(500).json({ success: false, code: 'AFDIAN_SYNC_FAILED', message: '同步失败：' + String((e && e.message) || e) });
      }
    });

    // 把某笔爱发电订单绑定到指定账号（人工对账后开通）。
    app.post('/api/v2/admin/subscription/afdian-orders/:no/bind', authMiddleware, adminMiddleware, (req, res) => {
      const txn = String(req.params.no || '').trim();
      const rec = one("SELECT * FROM afdian_paid_orders WHERE out_trade_no = ?", [txn]);
      if (!rec) return res.status(404).json({ success: false, code: 'AFDIAN_ORDER_NOT_FOUND', message: '订单不存在' });
      const body = req.body || {};
      const targetId = toInt(body.userId, 0);
      const username = String(body.username || '').trim();
      const user = targetId > 0
        ? one("SELECT * FROM users WHERE id = ?", [targetId])
        : username ? one("SELECT * FROM users WHERE lower(username) = lower(?)", [username]) : null;
      if (!user) return res.status(404).json({ success: false, code: 'USER_NOT_FOUND', message: '用户不存在' });
      if (rec.status === 'claimed' && toInt(rec.user_id, 0) && toInt(rec.user_id, 0) !== toInt(user.id, 0)) {
        return res.status(409).json({ success: false, code: 'AFDIAN_ORDER_CLAIMED', message: '该订单已绑定到其他账号，需先作废' });
      }
      if (rec.status === 'claimed' && toInt(rec.user_id, 0) === toInt(user.id, 0)) {
        return res.status(409).json({ success: false, code: 'AFDIAN_ORDER_CLAIMED', message: '该订单已绑定给这个账号' });
      }
      const planCode = String(body.planCode || '').trim().toLowerCase();
      let cents = toInt(rec.amount_cents, 0);
      if (cents <= 0) {
        try {
          const v = afdianOrderValue(JSON.parse(rec.raw || 'null'));
          if (v && v.valueCents > 0) cents = v.valueCents;
        } catch (e) { /* ignore */ }
      }
      const plan = planCode ? planRow(planCode) : afdianPlanFor(cents, rec.plan_title);
      if (!plan) return res.status(404).json({ success: false, code: 'PLAN_NOT_FOUND', message: '套餐不存在' });
      // 自动补发过兑换码的订单：管理员指定了别的套餐就按套餐人工开通（顺便把没用的补发码停掉）；
      // 没指定套餐就核销那个兑换码（保证和用户手里的码是同一份权益，不会重复发）。
      const fallbackCodeId = toInt(rec.redeem_code_id, 0);
      if (fallbackCodeId) {
        const codeRow = one("SELECT * FROM redeem_codes WHERE id = ?", [fallbackCodeId]);
        if (!planCode && codeRow && codeRow.status === 'active' && toInt(codeRow.used_count, 0) < toInt(codeRow.max_uses, 1)) {
          const consumed = consumeRedeemCode(codeRow, user.id, {
            source: 'redeem', note: `爱发电订单 ${txn} 管理员绑定`, eventKind: 'afdian_bind', eventExtra: { txn, bind: true }, orderNo: txn,
          });
          if (consumed) {
            run("UPDATE afdian_paid_orders SET status = 'claimed', amount_cents = ?, user_id = ?, claimed_at = ? WHERE out_trade_no = ?",
              [cents, user.id, nowIso(), txn]);
            afdianLink(rec.afdian_user_id, user.id);
            saveDb();
            const cFresh = one("SELECT * FROM users WHERE id = ?", [user.id]);
            return res.json({
              success: true,
              message: `已把爱发电订单 ${txn} 绑定到 ${user.username}，核销其补发兑换码并开通 ${planNameOf(codeRow.plan_code || plan.code)}（${consumed.days} 天）`,
              data: { user: { id: user.id, username: user.username }, planCode: codeRow.plan_code || plan.code, entitlement: entitlementOf(cFresh) },
            });
          }
        }
        if (codeRow && codeRow.status === 'active') {
          invalidateAfdianFallbackCode(txn, 'admin_bind');
        }
      }
      const grant = afdianGrantTo(user.id, plan, cents, txn, rec.remark, rec.afdian_user_id);
      // 2026-12-30：管理员按其它套餐开通 → 该订单自动补发的兑换码必须失效（上面的 helper 已处理，这里再兜底一次）。
      invalidateAfdianFallbackCode(txn, 'admin_bind');
      run("UPDATE afdian_paid_orders SET status = 'claimed', amount_cents = ?, user_id = ?, order_id = ?, claimed_at = ? WHERE out_trade_no = ?",
        [cents, user.id, grant ? grant.orderId : null, nowIso(), txn]);
      addEvent(user.id, req.user.userId, 'afdian_bind', { txn, planCode: plan.code, amountCents: cents });
      saveDb();
      const fresh = one("SELECT * FROM users WHERE id = ?", [user.id]);
      res.json({
        success: true,
        message: `已把爱发电订单 ${txn} 绑定到 ${user.username}，开通 ${plan.name}（${plan.duration_days} 天）`,
        data: { user: { id: user.id, username: user.username }, planCode: plan.code, entitlement: entitlementOf(fresh) },
      });
    });

    // 重发/补发「自动补发兑换码」的爱发电私信（管理员；配好 API Token 后或买家说没收到时可手动触发）。
    app.post('/api/v2/admin/subscription/afdian-orders/:no/resend-code', authMiddleware, adminMiddleware, async (req, res) => {
      const txn = String(req.params.no || '').trim();
      const rec = one("SELECT * FROM afdian_paid_orders WHERE out_trade_no = ?", [txn]);
      if (!rec) return res.status(404).json({ success: false, code: 'AFDIAN_ORDER_NOT_FOUND', message: '订单不存在' });
      if (rec.status === 'claimed') {
        return res.status(409).json({ success: false, code: 'AFDIAN_ORDER_CLAIMED', message: '该订单已认领/开通，无需补发兑换码' });
      }
      let cents = toInt(rec.amount_cents, 0);
      if (cents <= 0) {
        try {
          const v = afdianOrderValue(JSON.parse(rec.raw || 'null'));
          if (v && v.valueCents > 0) cents = v.valueCents;
        } catch (e) { /* ignore */ }
      }
      if (cents <= 0) return res.status(409).json({ success: false, code: 'AFDIAN_AMOUNT_INVALID', message: '该订单没有可识别的金额，无法生成兑换码' });
      if (!afdianFallbackPlan(cents, rec.plan_title)) {
        return res.status(409).json({ success: false, code: 'AFDIAN_AMOUNT_TOO_LOW', message: '该订单金额低于套餐标价，不能补发兑换码；如确实到账请用「绑定」人工开通' });
      }
      const fb = await afdianEnsureFallbackCode(JSON.parse(rec.raw || '{}'), cents, txn, { force: true });
      saveDb();
      const ok = fb.delivery === 'sent';
      const freshRec = one("SELECT delivery_error FROM afdian_paid_orders WHERE out_trade_no = ?", [txn]);
      res.json({
        success: ok,
        code: ok ? undefined : 'AFDIAN_MSG_FAILED',
        message: ok ? `已把兑换码私信发给买家（${fb.code.slice(0, 11)}…）`
          : (fb.delivery === 'unconfigured' ? '兑换码已生成并显示在列表里；但要自动私信需要先在配置里填爱发电 API Token（apiUserId / apiToken）'
            : `兑换码已生成并显示在列表里，但私信发送失败：${(freshRec && freshRec.delivery_error) || '未知错误'}`),
        data: { redeemCode: fb.code, deliveryStatus: fb.delivery, planCode: fb.plan.code, days: fb.days },
      });
    });

    // 作废（退款 / 测试单）：只标记，不自动收回已开通权益；但该订单自动补发的兑换码必须失效。
    app.post('/api/v2/admin/subscription/afdian-orders/:no/reject', authMiddleware, adminMiddleware, (req, res) => {
      const txn = String(req.params.no || '').trim();
      const rec = one("SELECT * FROM afdian_paid_orders WHERE out_trade_no = ?", [txn]);
      if (!rec) return res.status(404).json({ success: false, code: 'AFDIAN_ORDER_NOT_FOUND', message: '订单不存在' });
      run("UPDATE afdian_paid_orders SET status = 'rejected' WHERE out_trade_no = ?", [txn]);
      const disabledCodeId = invalidateAfdianFallbackCode(txn, 'order_rejected');
      saveDb();
      res.json({
        success: true,
        message: disabledCodeId ? '已标记为无效订单，该订单自动补发的兑换码已失效' : '已标记为无效订单',
        data: { outTradeNo: txn, disabledCodeId: disabledCodeId || 0 },
      });
    });

    // ── 开发者（rank 3）专用：查询任意用户的订阅详情 ─────────────────────
    // 与 isStaff（管理员也算）区分开：改别人的订阅是最高权，只给开发者。
    app.get('/api/v2/admin/subscription/user', authMiddleware, developerMiddleware, (req, res) => {
      const ref = String(req.query.ref || '').trim();
      if (!ref) {
        return res.status(400).json({ success: false, code: 'INVALID_PARAM', message: '请提供用户 ID 或用户名（ref）' });
      }
      const user = /^\d+$/.test(ref)
        ? one("SELECT * FROM users WHERE id = ?", [toInt(ref, 0)])
        : one("SELECT * FROM users WHERE username = ?", [ref]);
      if (!user) {
        return res.status(404).json({ success: false, code: 'USER_NOT_FOUND', message: '用户不存在' });
      }
      const ent = entitlementOf(user);
      const syncedRole = syncSubscriberRole(user.id) || user.role;
      const nick = afdianNickOfUser(user.id);
      res.json({
        success: true,
        data: {
          user: { id: user.id, username: user.username, role: syncedRole, status: user.status },
          isStaff: !!ent.isStaff,
          licensed: !!ent.licensed,
          enforced: !!ent.enforced,
          subscription: ent.subscription || null,
          trial: ent.trial,
          afdian: {
            nickname: nick ? String(nick.display || nick.nickname || '') : '',
            afdianUserId: afdianLinkOfUser(user.id),
          },
        },
      });
    });

    // ── 开发者专用：直接修改任意用户的订阅到期时间 ───────────────────────
    // 四种方式且只能选一种：
    //   addDays     在当前到期日（未到期则从现在）基础上增加 N 天
    //   setDays     把到期日设为「从现在起 N 天」（覆盖式，可缩短）
    //   periodEnd   把到期日设为绝对时间（ISO / 'YYYY-MM-DD'）
    //   permanent   永久（9999-12-31）
    // 本端点**不**处理撤销 —— 撤销走已有的 /revoke（rank≥2 也可用）。
    app.post('/api/v2/admin/subscription/set-period', authMiddleware, developerMiddleware, (req, res) => {
      const body = req.body || {};
      const ref = String(body.ref || body.userId || body.username || '').trim();
      if (!ref) {
        return res.status(400).json({ success: false, code: 'INVALID_PARAM', message: '请提供用户 ID 或用户名（ref）' });
      }
      const user = /^\d+$/.test(ref)
        ? one("SELECT * FROM users WHERE id = ?", [toInt(ref, 0)])
        : one("SELECT * FROM users WHERE username = ?", [ref]);
      if (!user) {
        return res.status(404).json({ success: false, code: 'USER_NOT_FOUND', message: '用户不存在' });
      }
      const note = String(body.note || '').slice(0, 200);
      const addDays = toInt(body.addDays, 0);
      const setDays = toInt(body.setDays, 0);
      const periodEndRaw = String(body.periodEnd || body.setPeriodEnd || '').trim();
      const permanent = body.permanent === true || String(body.permanent) === 'true';
      const modes = [addDays > 0, setDays > 0, !!periodEndRaw, permanent].filter(Boolean).length;
      if (modes !== 1) {
        return res.status(400).json({
          success: false, code: 'INVALID_PARAM',
          message: '请只选一种方式：增加天数 / 设为 N 天 / 设为指定到期日 / 永久',
        });
      }
      const current = activeSubRow(user.id);
      const ts = nowIso();
      let endIso = null;
      let mode = '';
      if (permanent) {
        endIso = FOREVER_END_ISO;
        mode = 'permanent';
      } else if (addDays > 0) {
        if (addDays > FOREVER_DAYS) return res.status(400).json({ success: false, code: 'INVALID_PARAM', message: '天数超出上限' });
        const base = current ? toDate(current.period_end) : null;
        const start = base && base.getTime() > Date.now() ? base : new Date();
        endIso = new Date(start.getTime() + addDays * DAY_MS).toISOString();
        mode = 'addDays';
      } else if (setDays > 0) {
        if (setDays > FOREVER_DAYS) return res.status(400).json({ success: false, code: 'INVALID_PARAM', message: '天数超出上限' });
        endIso = new Date(Date.now() + setDays * DAY_MS).toISOString();
        mode = 'setDays';
      } else {
        const d = toDate(periodEndRaw);
        if (!d || isNaN(d.getTime())) {
          return res.status(400).json({ success: false, code: 'INVALID_PARAM', message: '到期日无法解析（请用 ISO 或 YYYY-MM-DD）' });
        }
        if (d.getTime() <= Date.now()) {
          return res.status(400).json({ success: false, code: 'INVALID_PARAM', message: '到期日必须晚于现在（如需让它立刻过期，用「撤销」）' });
        }
        endIso = d.toISOString();
        mode = 'periodEnd';
      }
      const planCode = permanent ? PERMANENT_PLAN_CODE : 'admin';
      if (current) {
        run(
          "UPDATE subscriptions SET plan_code = ?, status = 'active', period_end = ?, source = 'admin', source_id = NULL, note = ?, updated_at = ? WHERE id = ?",
          [planCode, endIso, note, ts, current.id]
        );
      } else {
        run(
          "INSERT INTO subscriptions (user_id, plan_code, status, period_start, period_end, auto_renew, source, source_id, note, created_at, updated_at) VALUES (?, ?, 'active', ?, ?, 0, 'admin', NULL, ?, ?, ?)",
          [user.id, planCode, ts, endIso, note, ts, ts]
        );
      }
      // 开发者是精确改到期日，无条件覆盖旧字段（与 activate「只延长不缩短」不同）。
      run(
        "UPDATE users SET vip_expire_at = ?, vip_level = (CASE WHEN vip_level = 'normal' OR vip_level IS NULL THEN 'vip' ELSE vip_level END) WHERE id = ?",
        [endIso, user.id]
      );
      addEvent(user.id, req.user.userId, 'dev_set_period', { mode, periodEnd: endIso, note });
      syncSubscriberRole(user.id);
      saveDb();
      const fresh = one("SELECT * FROM users WHERE id = ?", [user.id]);
      res.json({
        success: true,
        message: permanent
          ? `已为 ${fresh.username} 设置永久订阅`
          : `已将 ${fresh.username} 的订阅到期日改为 ${endIso.slice(0, 10)}`,
        data: {
          user: { id: fresh.id, username: fresh.username, role: fresh.role, status: fresh.status },
          isStaff: !!isStaff(fresh.role),
          licensed: true,
          enforced: !!subscriptionEnforced(),
          subscription: entitlementOf(fresh).subscription || null,
        },
      });
    });

    app.post('/api/v2/admin/subscription/revoke', authMiddleware, adminMiddleware, (req, res) => {
      const body = req.body || {};
      const targetId = toInt(body.userId, 0);
      const username = String(body.username || '').trim();
      const user = targetId > 0
        ? one("SELECT * FROM users WHERE id = ?", [targetId])
        : username ? one("SELECT * FROM users WHERE username = ?", [username]) : null;
      if (!user) return res.status(404).json({ success: false, code: 'USER_NOT_FOUND', message: '用户不存在' });
      const row = revoke(user.id, String(body.reason || '').slice(0, 200) || '管理员撤销', req.user.userId);
      if (!row) return res.status(404).json({ success: false, code: 'ORDER_NOT_FOUND', message: '该用户当前没有可撤销的订阅' });
      addEvent(user.id, req.user.userId, 'admin_revoke', { reason: String(body.reason || ''), subscriptionId: row.id });
      saveDb();
      const fresh = one("SELECT * FROM users WHERE id = ?", [user.id]);
      res.json({
        success: true,
        message: `已撤销 ${user.username} 的订阅`,
        data: { user: { id: user.id, username: user.username }, entitlement: entitlementOf(fresh) },
      });
    });

    // ── 订单支付确认（真实第三方渠道：如爱发电众筹付款成功后，管理员对订单确认）──
    app.post('/api/v2/admin/subscription/orders/:id/pay', authMiddleware, adminMiddleware, (req, res) => {
      const id = toInt(req.params.id, 0);
      const row = one("SELECT * FROM subscription_orders WHERE id = ?", [id]);
      if (!row) return res.status(404).json({ success: false, code: 'ORDER_NOT_FOUND', message: '订单不存在' });
      if (row.status !== 'pending') {
        return res.status(409).json({ success: false, code: 'ORDER_ALREADY_PAID', message: '订单已支付' });
      }
      // 沙箱订单不走这里；外部渠道（爱发电/微信/支付宝）付款成功后由管理员确认，走 markOrderPaid。
      const provider = row.provider && row.provider !== 'sandbox' ? row.provider : 'afdian';
      const r = markOrderPaid(row, provider, String(req.body.providerTxn || req.body.txn || ('EXT-' + String(row.order_no || id))), req.user.userId);
      if (!r || !r.activation) {
        return res.status(409).json({ success: false, code: 'ORDER_ALREADY_PAID', message: '订单状态已变化，无法确认支付' });
      }
      const user = one("SELECT * FROM users WHERE id = ?", [row.user_id]);
      res.json({
        success: true,
        message: `已确认订单 ${row.order_no}（${provider}）支付成功，订阅已开通`,
        data: { order: r.order, subscription: r.activation.subscription, entitlement: user ? entitlementOf(user) : null },
      });
    });

    // 爱发电（Afdian）Webhook 通知：订单支付成功（status=2）后由平台回调，自动确认并开通订阅。
    // 验签失败或幂等状态变化时同样以 { ec, em } 体回应，避免平台重复推送风暴。
    app.post('/api/v2/afdian/webhook', async (req, res) => {
      // 共享密钥：配置后必须带 ?token=xxx，否则任何人都能伪造一笔「已付款」推送。
      const secret = afdianWebhookSecret();
      if (secret) {
        const got = String(req.query.token || req.query.k || req.headers['x-afdian-token'] || '');
        if (got !== secret) {
          console.warn('[爱发电] Webhook 密钥不匹配，已拒绝');
          return res.status(403).json({ ec: 403, em: 'forbidden' });
        }
      }
      let result;
      try {
        result = await afdianHandleNotify(req.body || {});
      } catch (e) {
        console.error('[爱发电] Webhook 处理异常:', e && (e.stack || e.message || e));
        // 已落库的内容不受影响；回 ec=200 防止平台因内部异常无限重试（异常已打日志）。
        result = { httpCode: 200, ec: 200, em: 'ok', activated: false };
      }
      res.status(result.httpCode || 200).json({ ec: result.ec, em: result.em });
    });

    // ── 套餐管理 ─────────────────────────────────────────────────────────
    app.get('/api/v2/admin/subscription/plans', authMiddleware, adminMiddleware, (req, res) => {
      res.json({ success: true, data: all("SELECT * FROM subscription_plans ORDER BY sort ASC, code ASC").map(planAdmin) });
    });

    app.get('/api/v2/admin/subscription/plans/:code', authMiddleware, adminMiddleware, (req, res) => {
      const p = planRow(req.params.code);
      if (!p) return res.status(404).json({ success: false, code: 'PLAN_NOT_FOUND', message: '套餐不存在' });
      res.json({ success: true, data: planAdmin(p) });
    });

    function applyPlanUpdate(code, body) {
      const p = planRow(code);
      if (!p) return { error: { status: 404, code: 'PLAN_NOT_FOUND', message: '套餐不存在' } };
      const sets = [];
      const vals = [];
      const push = (col, v) => { sets.push(col + ' = ?'); vals.push(v); };
      if (body.name !== undefined) {
        const name = String(body.name).trim();
        if (!name || name.length > 40) return { error: { status: 400, code: 'INVALID_PARAM', message: '套餐名称需为 1-40 字' } };
        push('name', name);
      }
      const price = body.priceCents !== undefined ? body.priceCents : body.price_cents;
      if (price !== undefined) {
        const n = toInt(price, -1);
        if (n < 0 || n > 100000000) return { error: { status: 400, code: 'INVALID_PARAM', message: '价格（分）不合法' } };
        push('price_cents', n);
      }
      const duration = body.durationDays !== undefined ? body.durationDays : body.duration_days;
      if (duration !== undefined) {
        const n = toInt(duration, 0);
        if (n < 1 || n > 36500) return { error: { status: 400, code: 'INVALID_PARAM', message: '时长（天）不合法' } };
        push('duration_days', n);
      }
      if (body.badge !== undefined) push('badge', String(body.badge).slice(0, 16));
      if (body.sort !== undefined) push('sort', toInt(body.sort, 0));
      if (body.active !== undefined) push('active', body.active === true || body.active === 1 || body.active === '1' ? 1 : 0);
      if (!sets.length) return { error: { status: 400, code: 'INVALID_PARAM', message: '没有可更新的字段' } };
      vals.push(code);
      run(`UPDATE subscription_plans SET ${sets.join(', ')} WHERE code = ?`, vals);
      addEvent(0, null, 'plan_update', { code, fields: sets.map((s) => s.split(' ')[0]) });
      saveDb();
      return { plan: planRow(code) };
    }

    app.put('/api/v2/admin/subscription/plans/:code', authMiddleware, adminMiddleware, (req, res) => {
      const r = applyPlanUpdate(String(req.params.code).toLowerCase(), req.body || {});
      if (r.error) return res.status(r.error.status).json({ success: false, code: r.error.code, message: r.error.message });
      res.json({ success: true, message: '套餐已更新', data: planAdmin(r.plan) });
    });

    app.put('/api/v2/admin/subscription/plans', authMiddleware, adminMiddleware, (req, res) => {
      const body = req.body || {};
      const list = Array.isArray(body.plans) ? body.plans : (body.code ? [body] : null);
      if (!list) return res.status(400).json({ success: false, code: 'INVALID_PARAM', message: '请提交套餐列表' });
      const updated = [];
      for (const item of list) {
        const code = String(item.code || '').toLowerCase();
        if (!code) return res.status(400).json({ success: false, code: 'INVALID_PARAM', message: '缺少套餐 code' });
        const r = applyPlanUpdate(code, item);
        if (r.error) return res.status(r.error.status).json({ success: false, code: r.error.code, message: r.error.message });
        updated.push(planAdmin(r.plan));
      }
      res.json({ success: true, message: `已更新 ${updated.length} 个套餐`, data: updated });
    });

    // ── 兑换码管理 ───────────────────────────────────────────────────────
    // newRedeemCode / redeemHash 已提到 create() 外层（自动补发兑换码也要用）。
    function redeemAdmin(row) {
      return {
        id: row.id,
        codePrefix: row.code_prefix || '',
        planCode: row.plan_code || '',
        planName: row.plan_code ? planNameOf(row.plan_code) : '',
        durationDays: toInt(row.duration_days, 0),
        status: row.status,
        maxUses: toInt(row.max_uses, 1),
        usedCount: toInt(row.used_count, 0),
        usedBy: row.used_by || null,
        usedByUsername: row.used_by_username || '',
        usedAt: isoOrNull(row.used_at),
        // 2026-12-30：绑定/核销的订单号（自动补发码 = 爱发电订单号；普通码 = 核销生成的兑换订单号）
        orderNo: row.order_no || '',
        usedOrderNo: row.used_order_no || '',
        expiresAt: isoOrNull(row.expires_at),
        note: row.note || '',
        createdBy: row.created_by || null,
        createdAt: isoOrNull(row.created_at),
      };
    }
    const REDEEM_SELECT = "SELECT r.*, u.username AS used_by_username FROM redeem_codes r LEFT JOIN users u ON u.id = r.used_by";

    app.get('/api/v2/admin/subscription/redeem-codes', authMiddleware, adminMiddleware, (req, res) => {
      const where = [];
      const params = [];
      const status = String(req.query.status || '').trim();
      if (status) { where.push('r.status = ?'); params.push(status); }
      const query = String(req.query.query || '').trim();
      if (query) {
        where.push('(r.code_prefix LIKE ? OR r.note LIKE ? OR r.plan_code LIKE ? OR r.order_no LIKE ? OR r.used_order_no LIKE ? OR u.username LIKE ?)');
        params.push('%' + query + '%', '%' + query + '%', '%' + query + '%', '%' + query + '%', '%' + query + '%', '%' + query + '%');
      }
      const sqlWhere = where.length ? ' WHERE ' + where.join(' AND ') : '';
      const limit = clamp(toInt(req.query.limit, 20), 1, 100);
      const page = Math.max(1, toInt(req.query.page, 1));
      const offset = (page - 1) * limit;
      const totalRow = one("SELECT COUNT(*) AS n FROM redeem_codes r LEFT JOIN users u ON u.id = r.used_by" + sqlWhere, params);
      const rows = all(REDEEM_SELECT + sqlWhere + " ORDER BY r.id DESC LIMIT ? OFFSET ?", params.concat([limit, offset]));
      res.json({
        success: true,
        data: {
          codes: rows.map(redeemAdmin),
          total: toInt(totalRow && totalRow.n, 0),
          page,
          limit,
        },
      });
    });

    app.post('/api/v2/admin/subscription/redeem-codes', authMiddleware, adminMiddleware, (req, res) => {
      const body = req.body || {};
      const count = clamp(toInt(body.count, 1), 1, 100);
      const planCode = String(body.planCode || body.plan_code || '').trim().toLowerCase();
      const plan = planCode ? planRow(planCode) : null;
      if (planCode && !plan) return res.status(404).json({ success: false, code: 'PLAN_NOT_FOUND', message: '套餐不存在' });
      // 永久套餐不出兑换码：它没有价格、也不该在市面上流通（要送永久直接人工开通）。
      if (plan && isPermanentPlan(plan)) {
        return res.status(400).json({ success: false, code: 'PLAN_NOT_ON_SALE', message: '永久订阅只能人工开通，不生成兑换码' });
      }
      const explicitDays = toInt(body.durationDays !== undefined ? body.durationDays : body.duration_days, 0);
      const days = clamp(explicitDays > 0 ? explicitDays : (plan ? toInt(plan.duration_days, 0) : 0), 0, 36500);
      if (!days) return res.status(400).json({ success: false, code: 'INVALID_PARAM', message: '请指定套餐或兑换天数' });
      const maxUses = clamp(toInt(body.maxUses !== undefined ? body.maxUses : body.max_uses, 1), 1, 1000);
      let expiresAt = null;
      if (body.expiresAt !== undefined || body.expires_at !== undefined) {
        const d = toDate(body.expiresAt !== undefined ? body.expiresAt : body.expires_at);
        if (!d) return res.status(400).json({ success: false, code: 'INVALID_PARAM', message: '过期时间格式不正确' });
        expiresAt = d.toISOString();
      }
      const note = String(body.note || '').slice(0, 200);
      const ts = nowIso();
      const created = [];
      for (let i = 0; i < count; i++) {
        let plain = newRedeemCode();
        // 极小概率碰撞：重生成一次即可。
        if (one("SELECT id FROM redeem_codes WHERE code_hash = ?", [redeemHash(plain)])) plain = newRedeemCode();
        run(
          "INSERT INTO redeem_codes (code_hash, code_prefix, plan_code, duration_days, status, max_uses, used_count, expires_at, note, created_by, created_at) VALUES (?, ?, ?, ?, 'active', ?, 0, ?, ?, ?, ?)",
          [redeemHash(plain), plain.slice(0, 11), planCode || null, days, maxUses, expiresAt, note, req.user.userId, ts]
        );
        created.push({ id: one("SELECT id FROM redeem_codes WHERE code_hash = ?", [redeemHash(plain)]).id, code: plain, planCode: planCode || '', durationDays: days });
      }
      addEvent(0, req.user.userId, 'redeem_code_create', { count, planCode: planCode || '', days, maxUses });
      saveDb();
      res.json({
        success: true,
        message: `已生成 ${created.length} 个兑换码（明文仅显示这一次，请立即保存）`,
        data: { codes: created, count: created.length },
      });
    });

    app.put('/api/v2/admin/subscription/redeem-codes/:id', authMiddleware, adminMiddleware, (req, res) => {
      const id = toInt(req.params.id, 0);
      const row = one("SELECT * FROM redeem_codes WHERE id = ?", [id]);
      if (!row) return res.status(404).json({ success: false, code: 'CODE_INVALID', message: '兑换码不存在' });
      const body = req.body || {};
      const sets = [];
      const vals = [];
      if (body.status !== undefined) {
        const status = String(body.status);
        if (!['active', 'disabled'].includes(status)) return res.status(400).json({ success: false, code: 'INVALID_PARAM', message: '状态只能是 active / disabled' });
        if (status === 'active' && row.status === 'used') return res.status(409).json({ success: false, code: 'CODE_USED', message: '已使用的兑换码不能重新启用' });
        // 2026-12-30：来源订单已开通/已作废的自动补发码不能重新启用（否则会出现「订单已开通，码还能再兑一次」）。
        if (status === 'active' && row.status === 'disabled') {
          const linked = one("SELECT out_trade_no, status FROM afdian_paid_orders WHERE redeem_code_id = ? ORDER BY created_at DESC LIMIT 1", [id]);
          if (linked && (linked.status === 'claimed' || linked.status === 'rejected')) {
            return res.status(409).json({
              success: false, code: 'CODE_ORDER_CLOSED',
              message: linked.status === 'claimed'
                ? '该订单已开通，自动补发的兑换码已失效，不能重新启用'
                : '该订单已作废，自动补发的兑换码已失效，不能重新启用',
            });
          }
        }
        sets.push('status = ?'); vals.push(status);
      }
      if (body.note !== undefined) { sets.push('note = ?'); vals.push(String(body.note).slice(0, 200)); }
      if (!sets.length) return res.status(400).json({ success: false, code: 'INVALID_PARAM', message: '没有可更新的字段' });
      vals.push(id);
      run(`UPDATE redeem_codes SET ${sets.join(', ')} WHERE id = ?`, vals);
      addEvent(row.used_by || 0, req.user.userId, 'redeem_code_update', { id, status: body.status, note: body.note });
      saveDb();
      res.json({ success: true, message: '兑换码已更新', data: redeemAdmin(one(REDEEM_SELECT + " WHERE r.id = ?", [id])) });
    });

    // ── 删除兑换码（2026-11 用户要求：管理员可删卡密）────────────────────
    // 只删这条码本身；已用它开通过的订阅**不动**（那是用户的权益，不是码的附属物）。
    // 已使用的码也允许删（清理记录），审计里留下前缀与使用者。
    app.delete('/api/v2/admin/subscription/redeem-codes/:id', authMiddleware, adminMiddleware, (req, res) => {
      const id = toInt(req.params.id, 0);
      const row = one("SELECT * FROM redeem_codes WHERE id = ?", [id]);
      if (!row) return res.status(404).json({ success: false, code: 'CODE_INVALID', message: '兑换码不存在' });
      run("DELETE FROM redeem_codes WHERE id = ?", [id]);
      addEvent(row.used_by || 0, req.user.userId, 'redeem_code_delete', {
        id, prefix: row.code_prefix, status: row.status, planCode: row.plan_code || '',
        durationDays: toInt(row.duration_days, 0),
      });
      saveDb();
      res.json({
        success: true,
        message: `已删除兑换码 ${row.code_prefix}…`,
        data: { id, prefix: row.code_prefix, status: row.status },
      });
    });

    // 批量删除兑换码（最多 100 条）
    app.post('/api/v2/admin/subscription/redeem-codes/batch-delete', authMiddleware, adminMiddleware, (req, res) => {
      const rawIds = Array.isArray(req.body && req.body.ids) ? req.body.ids : [];
      const ids = rawIds.map((v) => toInt(v, 0)).filter((v) => v > 0).slice(0, 100);
      if (!ids.length) return res.status(400).json({ success: false, code: 'INVALID_PARAM', message: '请先选择要删除的兑换码' });
      const ph = ids.map(() => '?').join(',');
      const rows = all(`SELECT id, code_prefix, status, plan_code FROM redeem_codes WHERE id IN (${ph})`, ids);
      if (!rows.length) return res.status(404).json({ success: false, code: 'CODE_INVALID', message: '兑换码不存在' });
      run(`DELETE FROM redeem_codes WHERE id IN (${ph})`, ids);
      for (const r of rows) {
        addEvent(0, req.user.userId, 'redeem_code_delete', {
          id: r.id, prefix: r.code_prefix, status: r.status, planCode: r.plan_code || '', batch: true,
        });
      }
      saveDb();
      res.json({ success: true, message: `已删除 ${rows.length} 个兑换码`, data: { deleted: rows.length, ids: rows.map((r) => r.id) } });
    });
  }

  // ══════════════════════════════════════════════════════════════════════
  // 支付页 HTML（服务端渲染，无外部资源；token 即凭证，注意转义）
  // ══════════════════════════════════════════════════════════════════════
  function renderMessagePage(title, desc) {
    return `<!doctype html><html lang="zh-CN"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>${escapeHtml(title)} · KunClient</title>
<style>body{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;background:#0f1420;color:#e8ecf6;font:14px/1.7 system-ui,-apple-system,"Segoe UI",sans-serif}
.card{max-width:420px;padding:36px 32px;border-radius:18px;background:#171d2c;border:1px solid #263044;text-align:center}
h1{font-size:20px;margin:0 0 12px}p{color:#9aa6bd;margin:0}a{color:#5ab0ff;text-decoration:none}</style>
</head><body><div class="card"><h1>${escapeHtml(title)}</h1><p>${escapeHtml(desc)}</p>
<p style="margin-top:22px"><a href="/console">返回用户控制台</a></p></div></body></html>`;
  }

  function renderPayPage(row, opts) {
    const plan = planRow(row.plan_code);
    const planName = (plan && plan.name) || SOURCE_PLAN_NAMES[row.plan_code] || row.plan_code;
    const amount = (toInt(row.amount_cents, 0) / 100).toFixed(2);
    const paid = row.status === 'paid';
    const closed = row.status === 'closed' || row.status === 'refunded';
    const expireAt = isoOrNull(row.pay_token_expires_at) || nowIso();
    const canSandbox = opts.sandbox && row.status === 'pending' && row.provider === 'sandbox';
    const isAfdian = row.provider === 'afdian';
    const isEpay = row.provider === 'epay' && epayEnabled();
    const epayChannelNames = { alipay: '支付宝支付', wxpay: '微信支付', qqpay: 'QQ 钱包支付' };
    const epayButtons = isEpay && row.status === 'pending'
      ? epayChannels().map((ch) =>
          `<a class="payEpayBtn epay-${ch}" href="${escapeHtml(epaySubmitUrl(row, ch))}">${escapeHtml(epayChannelNames[ch] || ch)}</a>`).join('')
      : '';
    const campaignUrl = afdianPlanUrl(row.plan_code);
    const afdianPayHref = campaignUrl + (row.order_no ? '?custom_order_id=' + encodeURIComponent(String(row.order_no)) : '');
    const tokenJson = JSON.stringify(String(row.pay_token || ''));
    return `<!doctype html><html lang="zh-CN"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>订阅支付 · KunClient</title>
<style>
  :root{color-scheme:dark}
  body{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;padding:24px;box-sizing:border-box;
    background:radial-gradient(1200px 600px at 50% -10%,#1d2a44,#0f1420 60%);color:#e8ecf6;
    font:14px/1.7 system-ui,-apple-system,"Segoe UI","Microsoft YaHei",sans-serif}
  .card{width:100%;max-width:440px;padding:32px;border-radius:20px;background:#171d2c;border:1px solid #263044;
    box-shadow:0 24px 60px rgba(0,0,0,.35)}
  .kicker{font-size:12px;letter-spacing:.16em;color:#5ab0ff;text-transform:uppercase}
  h1{font-size:22px;margin:6px 0 18px}
  .row{display:flex;justify-content:space-between;gap:16px;padding:10px 0;border-bottom:1px dashed #263044}
  .row:last-of-type{border-bottom:0}
  .k{color:#9aa6bd}.v{font-weight:600;word-break:break-all;text-align:right}
  .amount{font-size:34px;font-weight:800;color:#fff;margin:14px 0 4px}
  .amount small{font-size:16px;font-weight:500;color:#9aa6bd}
  .badge{display:inline-block;padding:2px 10px;border-radius:999px;font-size:12px;background:#1e3a2b;color:#6ee7a8}
  .badge.closed{background:#3a2b1e;color:#f6b45b}
  button{width:100%;margin-top:22px;padding:13px;border:0;border-radius:12px;background:#2f81f7;color:#fff;
    font-size:15px;font-weight:700;cursor:pointer}
  button:disabled{opacity:.45;cursor:not-allowed}
  a#payBtn, a.payAfdianBtn, a.payEpayBtn{display:block;width:100%;margin-top:14px;padding:13px;border:0;border-radius:12px;background:#2f81f7;color:#fff;
    font-size:15px;font-weight:700;cursor:pointer;text-align:center;text-decoration:none;line-height:1.4;box-sizing:border-box}
  a.payEpayBtn.epay-alipay{background:#1677ff}
  a.payEpayBtn.epay-wxpay{background:#07c160}
  a.payEpayBtn.epay-qqpay{background:#12b7f5}
  .note{margin-top:14px;font-size:12px;color:#7d8aa3;text-align:center}
  .err{margin-top:12px;color:#ff7b72;font-size:13px;text-align:center;min-height:18px}
  .ok{margin-top:12px;color:#6ee7a8;font-size:13px;text-align:center;min-height:18px}
  .void-notice{margin:16px 0 6px;padding:16px 18px;border-radius:14px;border:3px solid #ff4d4f;
    background:linear-gradient(90deg,#b91c1c 0%,#dc2626 55%,#ea580c 100%);color:#fff;
    font-size:19px;font-weight:900;line-height:1.55;text-align:left;letter-spacing:.3px;
    box-shadow:0 10px 30px rgba(220,38,38,.5);animation:voidPulse 1.6s ease-in-out infinite}
  .void-notice b{display:inline-block;background:#fff;color:#b91c1c;padding:2px 10px;border-radius:6px;
    font-size:19px;font-weight:900;margin-right:8px;white-space:nowrap}
  .void-notice span{display:block;margin-top:5px;font-size:14px;font-weight:700;color:#fff}
  @keyframes voidPulse{0%,100%{transform:scale(1);box-shadow:0 8px 24px rgba(220,38,38,.45)}50%{transform:scale(1.025);box-shadow:0 12px 38px rgba(255,77,79,.8)}}
  a{color:#5ab0ff}
</style></head><body><div class="card">
  <div class="kicker">KunClient 订阅</div>
  <h1>${escapeHtml(planName)}</h1>
  <div class="amount">￥${amount} <small>${escapeHtml(row.currency || 'CNY')}</small></div>
  <div>${paid ? '<span class="badge">已支付</span>' : closed ? '<span class="badge closed">已关闭</span>' : '<span class="badge">待支付</span>'}</div>
  ${!paid && !closed ? `<div class="void-notice">⚠ <b>虚拟商品 · 不退不换</b><span>订阅属于虚拟商品，支付成功立即自动开通，<u>一经售出/开通不支持退款、退换</u>，请确认套餐与金额后再付款。</span></div>` : ''}
  <div style="margin-top:14px">
    <div class="row"><span class="k">订单号</span><span class="v">${escapeHtml(row.order_no)}</span></div>
    <div class="row"><span class="k">套餐</span><span class="v">${escapeHtml(planName)}</span></div>
    ${paid && row.paid_at ? `<div class="row"><span class="k">支付时间</span><span class="v">${escapeHtml(String(row.paid_at).replace('T', ' ').slice(0, 19))} UTC</span></div>` : ''}
    ${!paid && !closed ? `<div class="row"><span class="k">剩余时间</span><span class="v" id="countdown">--</span></div>` : ''}
  </div>
  ${canSandbox
    ? `<button id="payBtn">完成沙箱支付</button>
       <div class="note">当前为沙箱测试环境，点击按钮模拟支付成功，不会产生真实扣款。</div>`
    : (isEpay && row.status === 'pending')
      ? `${epayButtons}
         <div class="note">点击上方按钮跳转收银台完成支付（支付宝 / 微信）。<b>付款后自动到账、自动开通</b>，不需要填备注；本页会自动刷新支付结果（若未刷新，回到控制台订单页即可查看）。</div>`
      : isAfdian && row.status === 'pending'
      ? `<a id="payBtn" class="payAfdianBtn" href="${escapeHtml(afdianPayHref)}" target="_blank" rel="noopener">前往爱发电（Afdian）项目完成支付</a>
         <div class="note">当前通过爱发电（Afdian）支付：点击上方按钮前往产品页付款。付款时请在「备注 / 留言」里填你的 KunClient 用户名，付款后会自动开通；忘了写备注也不要紧 —— 回到客户端「订阅」窗口输入爱发电订单号即可认领。</div>`
      : paid ? `<div class="ok">订阅已开通，可关闭本页回到控制台查看。</div>`
        : `<div class="note">该订单当前不可支付，请回到控制台重新下单。</div>`}
  <div class="err" id="err"></div>
  <div class="note"><a href="/console">返回控制台</a></div>
</div>
<script>
(function(){
  var token = ${tokenJson};
  var expireMs = new Date(${JSON.stringify(expireAt)}).getTime();
  var cEl = document.getElementById('countdown');
  function tick(){
    if(!cEl) return;
    var left = Math.max(0, expireMs - Date.now());
    var m = Math.floor(left/60000), s = Math.floor(left%60000/1000);
    cEl.textContent = left > 0 ? (m + ' 分 ' + (s<10?'0':'') + s + ' 秒') : '已过期';
  }
  tick(); if(cEl) setInterval(tick, 1000);
  var epayPending = ${isEpay && row.status === 'pending' ? 'true' : 'false'};
  if (epayPending) {
    setInterval(function(){
      fetch('/api/v2/pay/' + encodeURIComponent(token) + '/status', {cache: 'no-store'})
        .then(function(r){ return r.json(); })
        .then(function(j){ if (j && j.success && j.data && j.data.status === 'paid') location.reload(); })
        .catch(function(){});
    }, 3000);
  }
  var btn = document.getElementById('payBtn');
  if(!btn) return;
  if (btn.tagName === 'A') { return; } // 外部支付渠道（爱发电）：锚点默认跳转，无需本地确认
  btn.addEventListener('click', async function(){
    btn.disabled = true;
    var errEl = document.getElementById('err');
    errEl.textContent = '';
    try {
      var res = await fetch('/api/v2/pay/' + encodeURIComponent(token) + '/sandbox', {
        method: 'POST', headers: {'Content-Type': 'application/json'}, body: '{}'
      });
      var j = await res.json().catch(function(){ return {}; });
      if (res.ok && j.success) { location.reload(); return; }
      errEl.textContent = j.message || ('支付失败（' + res.status + '）');
    } catch(e) { errEl.textContent = '网络异常，请稍后重试'; }
    btn.disabled = false;
  });
})();
</script></body></html>`;
  }

  // ── 2026-12-29：爱发电后台自动任务（不阻塞请求；测试/排障可用 SUBSCRIPTION_AFDIAN_JOBS=0 关掉）──
  // ① 每 5 分钟重试没发成功的「补发兑换码」私信（最多 8 次）；
  // ② 每 3 分钟用爱发电开放 API 主动对账最近订单（Webhook 掉线/丢推送也能自动到账或发码）。
  if (process.env.SUBSCRIPTION_AFDIAN_JOBS !== '0') {
    const safeRun = (fn) => { try { const p = fn(); if (p && p.catch) p.catch(() => {}); } catch (e) { /* ignore */ } };
    const t0 = setTimeout(() => { safeRun(() => afdianRetryDeliveries()); safeRun(() => afdianReconcileOrders({ maxAgeSec: 3 * 86400 })); }, 25 * 1000);
    const t1 = setInterval(() => safeRun(() => afdianRetryDeliveries()), 5 * 60 * 1000);
    const t2 = setInterval(() => safeRun(() => afdianReconcileOrders({ maxAgeSec: 3 * 86400 })), 3 * 60 * 1000);
    [t0, t1, t2].forEach((t) => { if (t && t.unref) t.unref(); });
  }
  // ── 果仔支付（易支付）主动对账：异步通知掉线/延迟时，每 2 分钟查单补入账 ──
  if (process.env.SUBSCRIPTION_EPAY_JOBS !== '0') {
    const safeRun = (fn) => { try { const p = fn(); if (p && p.catch) p.catch((e) => console.warn('[易支付] 对账任务异常', e && e.message)); } catch (e) { /* ignore */ } };
    const te0 = setTimeout(() => safeRun(() => epayReconcileOrders({ maxAgeSec: 86400 })), 20 * 1000);
    const te1 = setInterval(() => safeRun(() => epayReconcileOrders({ maxAgeSec: 86400 })), 2 * 60 * 1000);
    [te0, te1].forEach((t) => { if (t && t.unref) t.unref(); });
  }

  // ══════════════════════════════════════════════════════════════════════
  return {
    initSchema,
    seedPlans,
    migrateLegacy,
    entitlementOf,
    activate,
    revoke,
    syncSubscriberRole,
    reconcileSubscriberRoles,
    hasActiveEntitlement,
    statsSummary,
    registerRoutes,
    // 便于本地诊断/测试脚本按需读取，不是公开 API
    _internal: { activeSubRow, orderByToken, sandboxAllowed, trialDays, epaySign, epaySubmitUrl, epayReconcileOrders },
  };
}

module.exports = { create, FALLBACK_PLANS };