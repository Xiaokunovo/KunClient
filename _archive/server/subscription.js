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
  function paymentMethods() {
    return {
      sandbox: sandboxAllowed(),
      wechat: !!(payCfg().wechat && payCfg().wechat.enabled),
      alipay: !!(payCfg().alipay && payCfg().alipay.enabled),
      afdian: !!(payCfg().afdian && payCfg().afdian.enabled),
    };
  }
  /** 是否存在可用支付通道（沙箱 / 微信 / 支付宝 / 爱发电 任一开启）。 */
  function anyPaymentEnabled() {
    const m = paymentMethods();
    return !!(m.sandbox || m.wechat || m.alipay || m.afdian);
  }
  /** 是否开启「真实」第三方支付通道（沙箱除外）：用于决定下单走真实渠道还是沙箱。 */
  function realPaymentEnabled() {
    const m = paymentMethods();
    return !!(m.wechat || m.alipay || m.afdian);
  }
  /** 指定 provider 是否可用：sandbox 走 sandboxAllowed；其余查对应渠道开关（布尔值）。 */
  function providerUsable(provider) {
    const p = String(provider || '').trim().toLowerCase();
    if (p === 'sandbox') return sandboxAllowed();
    const m = paymentMethods();
    return m[p] === true;
  }
  /** 默认 provider：沙箱开启 → sandbox；否则取第一个已开放的真实通道。 */
  function defaultProvider() {
    const m = paymentMethods();
    if (m.sandbox) return 'sandbox';
    if (m.wechat) return 'wechat';
    if (m.alipay) return 'alipay';
    if (m.afdian) return 'afdian';
    return '';
  }
  /** 爱发电（Afdian）众筹支付链接：外部跳转到爱发电项目页完成支付。 */
  function afdianCampaignUrl() {
    const p = payCfg().afdian || {};
    const base = String(p.campaignUrl || p.baseUrl || 'https://www.afdian.com').trim().replace(/\/+$/, '');
    const id = String(p.campaignId || '').trim();
    const path = id && !/^(https?:)?\/\//i.test(id) ? '/' + id.replace(/^\/+/, '') : '';
    return base + path;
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

  function afdianHandleNotify(body) {
    const b = body || {};
    const data = (b.data && typeof b.data === 'object') ? b.data : null;
    const order = (data && data.order) || b.order || b;
    const typeOk = data ? String(data.type) === 'order' : String(b.type || 'order') === 'order';
    const status = Number((order && order.status) !== undefined ? order.status : 0);
    if (!typeOk || !order || status !== 2) {
      // 非交易成功订单（或结构不认）：视为已确认收到，避免平台重复推送风暴。
      return { httpCode: 200, ec: 200, em: 'ok', activated: false };
    }
    const sign = String((data && data.sign) || b.sign || '');
    // 仅在配置了公钥时强制验签（本地/测试未配置 → 跳过，生产在 config.local.json 配置 webhookPublicKey）。
    const pub = afdianWebhookPublicKey();
    if (pub && !afdianVerifySign(order, sign)) {
      // 签名失败：不处理，回 ec!=200 由平台判定失败并重试。
      return { httpCode: 200, ec: 400005, em: 'sign validation failed', activated: false };
    }
    const txn = String(order.out_trade_no || order.custom_order_id || '');
    const row = afdianFindPendingOrder(txn, order.custom_order_id);
    let activated = false;
    if (row) {
      // 金额校验：爱发电签名不覆盖 custom_order_id，且项目页允许自选金额。
      // 实付低于订单应付（欠费/选错档位）不自动开通，留给管理员对账后手动确认。
      const expectedCents = Math.max(0, toInt(row.amount_cents, 0));
      const paidCents = yuanToCents(order.total_amount);
      if (paidCents === null || paidCents < expectedCents) {
        console.warn(`[爱发电] Webhook 金额不足，未自动开通：orderNo=${row.order_no} expected=${expectedCents} paid=${String(order.total_amount)} txn=${txn}`);
        return { httpCode: 200, ec: 200, em: 'amount mismatch', activated: false };
      }
      markOrderPaid(row, 'afdian', txn || ('AFD-' + String(row.order_no || '')), null);
      activated = true;
    }
    return { httpCode: 200, ec: 200, em: 'ok', activated };
  }

  function subscriptionEnforced() {
    return subscriptionEnabled() && getSetting('subscription_enforced', subCfg().enforced === false ? '0' : '1') !== '0';
  }
  function trialEnabled() {
    return subscriptionEnabled() && getSetting('subscription_trial_enabled', subCfg().trial_enabled === false ? '0' : '1') !== '0';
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
    let licensed = true;
    let reason = '';
    if (!enforced) {
      licensed = true;
    } else if (staff) {
      licensed = true;
    } else if (hasPaidAccess) {
      licensed = true;
    } else if (toolExpireReached()) {
      licensed = false;
      reason = '工具授权已到期，请联系管理员续期';
    } else {
      licensed = false;
      reason = hadAny ? '订阅已到期，请续费后使用工具' : '需要开通订阅后才能使用工具';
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
      // 紧急回滚开关：客户端据此在「licensed=true 但没有 subscription 块」时放行，
      // 同时 UI 显示「订阅校验已关闭」。正常情况恒为 true。
      enforced: !!enforced,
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
      paidMode: false,
      vipRequired: false,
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
      const plans = all("SELECT * FROM subscription_plans ORDER BY sort ASC, code ASC")
        .filter(planSaleable)
        .map(planPublic)
        .filter((p) => p.durationDays > 0);
      res.json({
        success: true,
        data: plans,
        meta: { sandbox: sandboxAllowed(), paymentMethods: paymentMethods() },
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
      if (!subscriptionEnabled()) {
        return res.status(503).json({ success: false, code: 'PAYMENT_DISABLED', message: '订阅系统当前未启用' });
      }
      const pmNow = paymentMethods();
      const realEnabledNow = !!(pmNow.wechat || pmNow.alipay || pmNow.afdian);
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

      const plan = row.plan_code ? planRow(row.plan_code) : null;
      const days = clamp(
        toInt(row.duration_days, 0) || (plan ? toInt(plan.duration_days, 0) : 0),
        1, 36500
      );
      const nextUses = toInt(row.used_count, 0) + 1;
      const nowUsed = nextUses >= toInt(row.max_uses, 1);
      // 条件更新：并行/重复提交时第二次会命中 status/used_count 条件失败，不会重复发放。
      run(
        "UPDATE redeem_codes SET used_count = ?, status = ?, used_by = ?, used_at = ? " +
        "WHERE id = ? AND status = 'active' AND used_count = ?",
        [nextUses, nowUsed ? 'used' : 'active', req.user.userId, nowIso(), row.id, toInt(row.used_count, 0)]
      );
      const check = one("SELECT * FROM redeem_codes WHERE id = ?", [row.id]);
      if (!check || toInt(check.used_count, 0) !== nextUses) {
        return res.status(409).json({ success: false, code: 'CODE_USED', message: '兑换码已被使用' });
      }
      const activation = activate(req.user.userId, {
        days,
        planCode: row.plan_code || 'redeem',
        source: 'redeem',
        sourceId: row.id,
        eventKind: 'redeem',
        note: `兑换码 ${row.code_prefix || ''}`,
      });
      addEvent(req.user.userId, null, 'redeem', { codeId: row.id, codePrefix: row.code_prefix, days });
      saveDb();
      const fresh = one("SELECT * FROM users WHERE id = ?", [req.user.userId]);
      res.json({
        success: true,
        message: `兑换成功，已增加 ${days} 天订阅`,
        data: Object.assign({ days, planCode: row.plan_code || 'redeem' }, activation, {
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

    // ══════════════════════════════════════════════════════════════════
    // 管理端（Bearer + adminMiddleware；控制台走 v1 重写，不加签名）
    // ══════════════════════════════════════════════════════════════════
    app.get('/api/v2/admin/subscription/stats', authMiddleware, adminMiddleware, (req, res) => {
      res.json({ success: true, data: statsSummary() });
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
      res.json({
        success: true,
        data: {
          user: { id: user.id, username: user.username, role: user.role, status: user.status },
          isStaff: !!ent.isStaff,
          licensed: !!ent.licensed,
          enforced: !!ent.enforced,
          subscription: ent.subscription || null,
          trial: ent.trial,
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
    app.post('/api/v2/afdian/webhook', (req, res) => {
      const result = afdianHandleNotify(req.body || {});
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
    function newRedeemCode() {
      const seg = () => {
        let s = '';
        for (let i = 0; i < 4; i++) s += CODE_ALPHABET[crypto.randomBytes(1)[0] % CODE_ALPHABET.length];
        return s;
      };
      return `KS-${seg()}-${seg()}-${seg()}-${seg()}`;
    }
    const redeemHash = (plain) => crypto.createHash('sha256').update(String(plain).trim().toUpperCase(), 'utf8').digest('hex');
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
        where.push('(r.code_prefix LIKE ? OR r.note LIKE ? OR r.plan_code LIKE ?)');
        params.push('%' + query + '%', '%' + query + '%', '%' + query + '%');
      }
      const sqlWhere = where.length ? ' WHERE ' + where.join(' AND ') : '';
      const limit = clamp(toInt(req.query.limit, 20), 1, 100);
      const page = Math.max(1, toInt(req.query.page, 1));
      const offset = (page - 1) * limit;
      const totalRow = one("SELECT COUNT(*) AS n FROM redeem_codes r" + sqlWhere, params);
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
    const campaignUrl = afdianCampaignUrl();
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
  a#payBtn, a.payAfdianBtn{display:block;width:100%;margin-top:22px;padding:13px;border:0;border-radius:12px;background:#2f81f7;color:#fff;
    font-size:15px;font-weight:700;cursor:pointer;text-align:center;text-decoration:none;line-height:1.4}
  .note{margin-top:14px;font-size:12px;color:#7d8aa3;text-align:center}
  .err{margin-top:12px;color:#ff7b72;font-size:13px;text-align:center;min-height:18px}
  .ok{margin-top:12px;color:#6ee7a8;font-size:13px;text-align:center;min-height:18px}
  a{color:#5ab0ff}
</style></head><body><div class="card">
  <div class="kicker">KunClient 订阅</div>
  <h1>${escapeHtml(planName)}</h1>
  <div class="amount">￥${amount} <small>${escapeHtml(row.currency || 'CNY')}</small></div>
  <div>${paid ? '<span class="badge">已支付</span>' : closed ? '<span class="badge closed">已关闭</span>' : '<span class="badge">待支付</span>'}</div>
  <div style="margin-top:18px">
    <div class="row"><span class="k">订单号</span><span class="v">${escapeHtml(row.order_no)}</span></div>
    <div class="row"><span class="k">套餐</span><span class="v">${escapeHtml(planName)}</span></div>
    ${paid && row.paid_at ? `<div class="row"><span class="k">支付时间</span><span class="v">${escapeHtml(String(row.paid_at).replace('T', ' ').slice(0, 19))} UTC</span></div>` : ''}
    ${!paid && !closed ? `<div class="row"><span class="k">剩余时间</span><span class="v" id="countdown">--</span></div>` : ''}
  </div>
  ${canSandbox
    ? `<button id="payBtn">完成沙箱支付</button>
       <div class="note">当前为沙箱测试环境，点击按钮模拟支付成功，不会产生真实扣款。</div>`
    : isAfdian && row.status === 'pending'
      ? `<a id="payBtn" class="payAfdianBtn" href="${escapeHtml(afdianPayHref)}" target="_blank" rel="noopener">前往爱发电（Afdian）项目完成支付</a>
         <div class="note">当前通过爱发电（Afdian）众筹支付：点击上方按钮前往项目页付款；付款成功后由管理员在后台对该订单确认支付，订阅将自动开通。</div>`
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

  // ══════════════════════════════════════════════════════════════════════
  return {
    initSchema,
    seedPlans,
    migrateLegacy,
    entitlementOf,
    activate,
    revoke,
    statsSummary,
    registerRoutes,
    // 便于本地诊断/测试脚本按需读取，不是公开 API
    _internal: { activeSubRow, orderByToken, sandboxAllowed, trialDays },
  };
}

module.exports = { create, FALLBACK_PLANS };