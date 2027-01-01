/**
 * 订阅系统服务端端到端测试（2026-11）
 *
 * 跑法：
 *   cd _archive/server && node tools/test-subscription.js
 *
 * 设计：
 *   · 临时 DB + 随机端口，child_process 启动**真实 server.js**（不是 mock）；
 *   · 全部走 HTTP，用 fetch 断言接口行为；覆盖文档第 8 节必测项 1-10；
 *   · 分三个阶段复用同一个 DB 文件，覆盖「重启后迁移 / 到期 / 沙箱关闭」：
 *       阶段一：套餐 / 试用 / 下单→沙箱支付 / 叠加 / 兑换码 / 人工开通撤销 /
 *               卡密登录 / 作者豁免 / 限流与签名 / 管理端设置与统计；
 *       阶段二：停机直接改库 —— 插入旧 VIP 账号 + 把一个订阅改成已过期，重启验证迁移与到期；
 *       阶段三：PAYMENT_SANDBOX=0 重启，验证支付关闭时下单被拒（PAYMENT_DISABLED）。
 *   · 结束时清理临时库；任何 FAIL 都以退出码 1 结束。
 *
 * 注意：不要复用生产库；脚本只写 os.tmpdir() 下的临时文件。
 */
'use strict';

const { spawn } = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');
const net = require('net');
const crypto = require('crypto');
const initSqlJs = require('sql.js');
const bcrypt = require('bcryptjs');

const SERVER_DIR = path.resolve(__dirname, '..');
const DAY_MS = 24 * 60 * 60 * 1000;
// 测试专用管理员：不要用 config.local.json 里的真实账号/开发者账号。
// DEVELOPER_USER/PASS 显式传空串 = 关闭开发者播种（见 config.js 的 env 处理）。
const ADMIN_USER = 'subtest_admin';
const ADMIN_PASS = 'SubTest#' + crypto.randomBytes(3).toString('hex');
const DEV_USER = 'subtest_dev';
const DEV_PASS = 'DevTest#' + crypto.randomBytes(3).toString('hex');
const JWT_SECRET = crypto.randomBytes(32).toString('hex');
const SUFFIX = Date.now().toString(36) + crypto.randomBytes(2).toString('hex');
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

let BASE = '';
let passCount = 0;
let failCount = 0;
const failures = [];

function section(title) {
  console.log('\n\x1b[36m── ' + title + ' ──\x1b[0m');
}
function check(name, cond, detail) {
  if (cond) {
    passCount++;
    console.log('  \x1b[32mPASS\x1b[0m ' + name);
  } else {
    failCount++;
    failures.push(name + (detail ? ' :: ' + detail : ''));
    console.log('  \x1b[31mFAIL\x1b[0m ' + name + (detail ? '  [' + detail + ']' : ''));
  }
}
function eq(name, actual, expected) {
  const ok = JSON.stringify(actual) === JSON.stringify(expected);
  check(name, ok, ok ? '' : `expected=${JSON.stringify(expected)} actual=${JSON.stringify(actual)}`);
}
function inRange(name, actual, min, max) {
  check(name, Number.isFinite(actual) && actual >= min && actual <= max, `actual=${actual} range=${min}..${max}`);
}

// ── HTTP 小工具 ─────────────────────────────────────────────────────────
async function api(pathname, opts = {}) {
  const init = { method: opts.method || 'GET', headers: {} };
  if (opts.token) init.headers.Authorization = 'Bearer ' + opts.token;
  if (opts.headers) Object.assign(init.headers, opts.headers);
  if (opts.rawBody !== undefined) {
    init.headers['Content-Type'] = 'application/json';
    init.body = opts.rawBody;
  } else if (opts.body !== undefined) {
    init.headers['Content-Type'] = 'application/json';
    init.body = JSON.stringify(opts.body);
  }
  const res = await fetch(BASE + pathname, init);
  const text = await res.text();
  let json = null;
  try { json = JSON.parse(text); } catch { /* html / 空响应 */ }
  return { status: res.status, json, text, headers: res.headers };
}
async function login(username, password) {
  // 走原生客户端的 /api/v2 签名通道（官网 v1 通道 12-27 起要求人机验证码，测试没法过图形验证）。
  const p = '/api/v2/login';
  const body = JSON.stringify({ username, password });
  const r = await api(p, { method: 'POST', rawBody: body, headers: await signedHeaders('POST', p, '', body) });
  if (!r.json || !r.json.success) throw new Error(`登录失败 ${username}: ${r.status} ${r.text.slice(0, 200)}`);
  return r.json.data.token;
}
async function me(token) {
  const r = await api('/api/subscription/me', { token });
  if (!r.json || !r.json.success) throw new Error(`/subscription/me 失败: ${r.status} ${r.text.slice(0, 200)}`);
  return r.json.data;
}
async function profile(token) {
  const r = await api('/api/profile', { token });
  if (!r.json || !r.json.success) throw new Error(`/profile 失败: ${r.status} ${r.text.slice(0, 200)}`);
  return r.json.data;
}
async function register(username) {
  const p = '/api/v2/register';
  const body = JSON.stringify({ username, password: 'SubTest#12345', agree: true });
  const r = await api(p, { method: 'POST', rawBody: body, headers: await signedHeaders('POST', p, '', body) });
  if (!r.json || !r.json.success) throw new Error(`注册失败 ${username}: ${r.status} ${r.text.slice(0, 200)}`);
  return r.json.data.token;
}

// ── v2 签名（与 server.js sigGuard 同算法）──────────────────────────────
function sha256hex(s) { return crypto.createHash('sha256').update(s, 'utf8').digest('hex'); }
async function signedHeaders(method, pathname, token, bodyString) {
  const h = await api('/api/v2/client/handshake', { method: 'POST', body: {} });
  if (!h.json || !h.json.success) throw new Error('握手失败: ' + h.status + ' ' + h.text.slice(0, 200));
  const { sid, secret } = h.json.data;
  const ts = String(Date.now());
  const nonce = crypto.randomBytes(12).toString('hex');
  const body = bodyString || '';
  const sig = crypto.createHmac('sha256', secret)
    .update(ts + '\n' + nonce + '\n' + method + '\n' + pathname + '\n' + sha256hex(body))
    .digest('base64');
  return {
    'X-Sig-Sid': sid, 'X-Sig-Ts': ts, 'X-Sig-Nonce': nonce, 'X-Sig': sig,
    Authorization: 'Bearer ' + token,
  };
}

// ── v2 报文体加密（AES-256-GCM，与 server.js apiEncGuard 同算法）────────
const ENC_AAD = Buffer.from('KunClient-ENC-v1', 'utf8');
function hkdf32(ikm, salt, info) {
  return Buffer.from(crypto.hkdfSync('sha256', ikm, salt, Buffer.from(info, 'utf8'), 32));
}
function encKeysOf(sid, secretHex) {
  const ikm = Buffer.from(secretHex, 'hex');
  const salt = Buffer.from(sid, 'utf8');
  return {
    c2s: hkdf32(ikm, salt, 'kunclient-enc-v1/c2s'),
    s2c: hkdf32(ikm, salt, 'kunclient-enc-v1/s2c'),
  };
}
function encSeal(key, plaintext) {
  const iv = crypto.randomBytes(12);
  const cipher = crypto.createCipheriv('aes-256-gcm', key, iv, { authTagLength: 16 });
  cipher.setAAD(ENC_AAD);
  const ct = Buffer.concat([cipher.update(plaintext), cipher.final()]);
  return {
    enc: 'A256GCM', v: 1,
    iv: iv.toString('base64'),
    data: Buffer.concat([ct, cipher.getAuthTag()]).toString('base64'),
  };
}
function encOpen(key, envelope) {
  const iv = Buffer.from(String(envelope.iv || ''), 'base64');
  const data = Buffer.from(String(envelope.data || ''), 'base64');
  if (iv.length !== 12 || data.length < 16) throw new Error('bad envelope');
  const decipher = crypto.createDecipheriv('aes-256-gcm', key, iv, { authTagLength: 16 });
  decipher.setAAD(ENC_AAD);
  decipher.setAuthTag(data.subarray(data.length - 16));
  return Buffer.concat([decipher.update(data.subarray(0, data.length - 16)), decipher.final()]);
}
function encSignedHeaders(method, pathname, token, sid, secret, wireBody) {
  const upper = String(method).toUpperCase();
  const ts = String(Date.now());
  const nonce = crypto.randomBytes(12).toString('hex');
  const sig = crypto.createHmac('sha256', secret)
    .update(ts + '\n' + nonce + '\n' + upper + '\n' + pathname + '\n' + sha256hex(wireBody))
    .digest('base64');
  return {
    'X-Sig-Sid': sid, 'X-Sig-Ts': ts, 'X-Sig-Nonce': nonce, 'X-Sig': sig,
    'X-Enc': 'A256GCM', 'X-Enc-V': '1',
    Authorization: 'Bearer ' + token,
  };
}
async function encryptedRequest(method, pathname, token, bodyString) {
  const h = await api('/api/v2/client/handshake', { method: 'POST', body: {} });
  if (!h.json || !h.json.success || !h.json.data.enc) throw new Error('加密握手失败: ' + h.status + ' ' + h.text.slice(0, 200));
  const { sid, secret } = h.json.data;
  const keys = encKeysOf(sid, secret);
  const upper = String(method).toUpperCase();
  const wireBody = (upper === 'GET' || upper === 'HEAD')
    ? ''
    : JSON.stringify(encSeal(keys.c2s, Buffer.from(bodyString || '', 'utf8')));
  return {
    keys, sid, secret, wireBody,
    headers: encSignedHeaders(upper, pathname, token, sid, secret, wireBody),
  };
}

// ── 端口 / 子进程 ───────────────────────────────────────────────────────
function freePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.on('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const p = srv.address().port;
      srv.close(() => resolve(p));
    });
  });
}

class TestServer {
  constructor(dbPath, extraEnv = {}) {
    this.dbPath = dbPath;
    this.extraEnv = extraEnv;
    this.child = null;
    this.lines = [];
    this.exited = false;
    this.exitInfo = null;
  }
  async start(port) {
    this.port = port;
    this.lines = [];
    const env = Object.assign({}, process.env, {
      DB_PATH: this.dbPath,
      PORT: String(port),
      JWT_SECRET,
      MAIL_DISABLE: '1',
      ADMIN_USER,
      ADMIN_PASS,
      ADMIN_EMAIL: 'subtest@example.com',
      DEVELOPER_USER: DEV_USER,
      DEVELOPER_PASS: DEV_PASS,
      PUBLIC_URL: `http://127.0.0.1:${port}`,
      NODE_ENV: 'development',
      // 测试隔离：config.local.json 可能配置了生产支付开关（sandbox=false / afdian=true），
      // 必须用环境变量显式覆盖，否则各阶段开关会被本机私有配置污染。
      PAYMENT_SANDBOX: '1',
      PAYMENT_AFDIAN_ENABLED: '0',
      // 测试隔离：本机 config.local.json 可能已切 enforce，测试默认按灰度 optional 跑。
      API_ENC_MODE: 'optional',
    }, this.extraEnv);
    this.child = spawn(process.execPath, ['server.js'], {
      cwd: SERVER_DIR, env, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true,
    });
    const collect = (buf) => {
      const s = buf.toString('utf8');
      this.lines.push(s);
      if (process.env.SUB_TEST_VERBOSE) process.stdout.write('[server] ' + s);
    };
    this.child.stdout.on('data', collect);
    this.child.stderr.on('data', collect);
    this.exitInfo = new Promise((resolve) => {
      this.child.on('exit', (code, signal) => {
        this.exited = true;
        this.exitCode = code;
        this.exitSignal = signal;
        resolve({ code, signal });
      });
    });
    await this.waitReady();
  }
  async waitReady() {
    const deadline = Date.now() + 30000;
    let lastErr = '';
    while (Date.now() < deadline) {
      if (this.exited) throw new Error('server 提前退出: ' + this.output());
      try {
        const r = await fetch(`http://127.0.0.1:${this.port}/api/v2/client/handshake`);
        if (r.ok) return;
        lastErr = 'HTTP ' + r.status;
      } catch (e) { lastErr = e.message; }
      await sleep(200);
    }
    throw new Error('server 启动超时: ' + lastErr + '\n' + this.output());
  }
  output() { return this.lines.join('').slice(-4000); }
  async stop() {
    if (!this.child || this.exited) return;
    const pid = this.child.pid;
    try { this.child.kill('SIGTERM'); } catch { /* 已退出 */ }
    let done = await Promise.race([this.exitInfo.then(() => true), sleep(4000).then(() => false)]);
    if (!done) {
      // Windows 上 SIGTERM 不保证生效（且 exitCode 可能为 null、signalCode 有值，
      // 所以判断必须用 exited 标志，不能只看 exitCode）。taskkill 整棵进程树兜底。
      if (process.platform === 'win32') {
        try { require('child_process').spawnSync('taskkill', ['/PID', String(pid), '/T', '/F'], { windowsHide: true }); } catch { /* ignore */ }
      } else {
        try { process.kill(pid, 'SIGKILL'); } catch { /* ignore */ }
      }
      done = await Promise.race([this.exitInfo.then(() => true), sleep(4000).then(() => false)]);
    }
    if (!done) throw new Error('server 无法停止 pid=' + pid + '\n' + this.output());
  }
}

// ── 直接改库（阶段二：模拟「历史数据 + 已到期订阅」）─────────────────────
async function prebuildLegacy(dbPath, users) {
  const SQL = await initSqlJs();
  const db = new SQL.Database(fs.readFileSync(dbPath));
  const now = Date.now();
  const legacyName = 'legacy_' + SUFFIX;
  const legacyPass = 'Legacy#12345';
  const future = new Date(now + 45 * DAY_MS).toISOString();
  db.run(
    "INSERT INTO users (username, password, role, status, email, vip_expire_at, vip_level, created_at) VALUES (?, ?, 'user', 'active', '', ?, 'vip', datetime('now'))",
    [legacyName, bcrypt.hashSync(legacyPass, 10), future]
  );
  // 把一个普通用户改成「订阅已过期」：status 仍 active、period_end 已过去。
  const pastEnd = new Date(now - 2 * DAY_MS).toISOString();
  const pastStart = new Date(now - 32 * DAY_MS).toISOString();
  db.run(
    "INSERT INTO subscriptions (user_id, plan_code, status, period_start, period_end, auto_renew, source, source_id, note, created_at, updated_at) VALUES (?, 'monthly', 'active', ?, ?, 0, 'order', NULL, '测试已到期', ?, ?)",
    [users.expired.userId, pastStart, pastEnd, pastStart, pastEnd]
  );
  db.run("UPDATE users SET vip_expire_at = ? WHERE id = ?", [pastEnd, users.expired.userId]);
  fs.writeFileSync(dbPath, Buffer.from(db.export()));
  db.close();
  return { legacyName, legacyPass, future };
}

// ═══════════════════════════════════════════════════════════════════════
// 阶段一：完整业务流
// ═══════════════════════════════════════════════════════════════════════
async function phase1() {
  const adminToken = await login(ADMIN_USER, ADMIN_PASS);
  const userA = 'suba_' + SUFFIX;
  const userB = 'subb_' + SUFFIX;
  const userC = 'subc_' + SUFFIX;
  const tokenA = await register(userA);
  const tokenB = await register(userB);
  const tokenC = await register(userC);
  const idA = (await profile(tokenA)).id;
  const idB = (await profile(tokenB)).id;
  const idC = (await profile(tokenC)).id;
  const ctx = { adminToken, userA, userB, userC, tokenA, tokenB, tokenC, idA, idB, idC };

  // ① 套餐列表（公开）
  section('1) 套餐列表（公开）');
  let r = await api('/api/subscription/plans');
  check('plans 无需登录即可访问', r.status === 200 && r.json && r.json.success === true, `status=${r.status}`);
  const plans = (r.json && r.json.data) || [];
  const monthly = plans.find((p) => p.code === 'monthly');
  const yearly = plans.find((p) => p.code === 'yearly');
  check('包含月度套餐', !!monthly);
  eq('月度价格 2800 分', monthly && monthly.priceCents, 2800);
  eq('月度时长 30 天', monthly && monthly.durationDays, 30);
  check('包含年度套餐', !!yearly);
  eq('年度价格 12800 分', yearly && yearly.priceCents, 12800);
  eq('年度时长 365 天', yearly && yearly.durationDays, 365);

  // ② 新用户 /me：未订阅 → 不可用；试用可领
  section('2) 新用户权益 / 签名守卫');
  const meA = await me(tokenA);
  eq('/me 未订阅 licensed=false', meA.licensed, false);
  check('/me 未订阅 subscription=null', meA.subscription === null, JSON.stringify(meA.subscription));
  eq('/me 未订阅 trial.eligible=true', meA.trial.eligible, true);
  eq('/me trial.days=7', meA.trial.days, 7);
  eq('/me trial.used=false', meA.trial.used, false);
  check('/me 带中文拒绝原因', typeof meA.reason === 'string' && meA.reason.length > 0, meA.reason);
  check('/me serverTime 为 ISO', !isNaN(Date.parse(meA.serverTime)), meA.serverTime);

  r = await api('/api/v2/subscription/me', { token: tokenA });
  eq('v2 /me 无签名 → 401', r.status, 401);
  eq('v2 /me 无签名错误码 SIG_REQUIRED', r.json && r.json.code, 'SIG_REQUIRED');
  const sh = await signedHeaders('GET', '/api/v2/subscription/me', tokenA, '');
  r = await api('/api/v2/subscription/me', { headers: sh });
  check('v2 /me 带签名 → 200', r.status === 200 && r.json && r.json.success === true, `status=${r.status} body=${r.text.slice(0, 150)}`);
  check('/profile 也下发 entitlement', (await profile(tokenA)).entitlement && (await profile(tokenA)).entitlement.licensed === false);

  // ③ 作者豁免
  section('3) 作者豁免');
  const meAdmin = await me(adminToken);
  eq('管理员 licensed=true', meAdmin.licensed, true);
  eq('管理员 isStaff=true', meAdmin.isStaff, true);

  // ④ 试用（每账号一次）
  section('4) 试用（每账号一次）');
  r = await api('/api/subscription/trial', { method: 'POST', token: tokenA, body: {} });
  check('首次领取试用成功', r.status === 200 && r.json && r.json.success === true, `${r.status} ${r.text.slice(0, 200)}`);
  eq('试用天数=7', r.json && r.json.data && r.json.data.days, 7);
  let meTrial = await me(tokenA);
  eq('试用后 licensed=true', meTrial.licensed, true);
  eq('试用订阅 status=trialing', meTrial.subscription && meTrial.subscription.status, 'trialing');
  eq('试用订阅 source=trial', meTrial.subscription && meTrial.subscription.source, 'trial');
  eq('试用后 trial.used=true', meTrial.trial.used, true);
  eq('试用后 trial.eligible=false', meTrial.trial.eligible, false);
  r = await api('/api/subscription/trial', { method: 'POST', token: tokenA, body: {} });
  eq('重复领取 → 409', r.status, 409);
  eq('重复领取错误码 TRIAL_ALREADY_USED', r.json && r.json.code, 'TRIAL_ALREADY_USED');

  // ⑤ 下单 → 支付页 → 沙箱支付 → 权益生效
  section('5) 下单 → 沙箱支付 → 权益生效');
  r = await api('/api/subscription/orders', { method: 'POST', token: tokenA, body: { planCode: 'monthly', amountCents: 1 } });
  check('创建订单成功', r.status === 200 && r.json && r.json.success === true, `${r.status} ${r.text.slice(0, 200)}`);
  const order1 = (r.json && r.json.data) || {};
  eq('金额由服务端按套餐计算（忽略客户端金额）', order1.amountCents, 2800);
  eq('订单状态 pending', order1.status, 'pending');
  check('返回 payUrl', typeof order1.payUrl === 'string' && /\/pay\/[0-9a-f]{64}$/.test(order1.payUrl), order1.payUrl);
  const payPath1 = new URL(order1.payUrl).pathname;
  const payToken1 = payPath1.split('/').pop();

  // 轮询订单（未支付）
  r = await api('/api/subscription/orders/' + order1.id, { token: tokenA });
  check('订单轮询（pending）', r.status === 200 && r.json.data.status === 'pending' && r.json.data.orderNo === order1.orderNo);
  const listBefore = await api('/api/subscription/orders?limit=20', { token: tokenA });
  check('我的订单列表包含该订单', listBefore.json && listBefore.json.data.some((o) => o.id === order1.id));

  // 支付页（公开 HTML）
  r = await api(payPath1);
  check('支付页可公开访问', r.status === 200 && /text\/html/.test(r.headers.get('content-type') || ''), `status=${r.status}`);
  check('支付页显示金额 ￥28.00', r.text.includes('￥28.00'), r.text.slice(0, 200));
  check('支付页显示套餐名', r.text.includes('月度订阅'));
  check('支付页有倒计时', r.text.includes('countdown'));

  r = await api('/api/v2/pay/' + payToken1 + '/sandbox', { method: 'POST', body: {} });
  check('沙箱支付成功', r.status === 200 && r.json && r.json.success === true, `${r.status} ${r.text.slice(0, 200)}`);
  eq('沙箱订单状态 paid', r.json && r.json.data && r.json.data.order && r.json.data.order.status, 'paid');
  let me1 = await me(tokenA);
  eq('支付后 licensed=true', me1.licensed, true);
  eq('订阅来源 source=order', me1.subscription && me1.subscription.source, 'order');
  eq('订阅套餐 planCode=monthly', me1.subscription && me1.subscription.planCode, 'monthly');
  inRange('试用 7 天 + 月度 30 天 ≈ 37 天', me1.subscription && me1.subscription.daysLeft, 36, 37);

  // 支付幂等：重复确认不叠加
  const endAfterPay = me1.subscription.periodEnd;
  r = await api('/api/v2/pay/' + payToken1 + '/sandbox', { method: 'POST', body: {} });
  eq('重复沙箱确认 → 409', r.status, 409);
  eq('重复确认错误码 ORDER_ALREADY_PAID', r.json && r.json.code, 'ORDER_ALREADY_PAID');
  eq('重复确认不重复叠加', (await me(tokenA)).subscription.periodEnd, endAfterPay);

  // ⑥ 叠加续期
  section('6) 叠加续期（从当前到期日续算）');
  r = await api('/api/subscription/orders', { method: 'POST', token: tokenA, body: { planCode: 'monthly' } });
  const order2 = r.json.data;
  await api('/api/v2/pay/' + new URL(order2.payUrl).pathname.split('/').pop() + '/sandbox', { method: 'POST', body: {} });
  const me2 = await me(tokenA);
  const delta = Date.parse(me2.subscription.periodEnd) - Date.parse(endAfterPay);
  inRange('到期日精确延长 30 天', Math.round(delta / DAY_MS), 30, 30);
  inRange('累计剩余 ≈ 67 天', me2.subscription.daysLeft, 66, 67);

  // ⑦ 兑换码（一次 / 无效 / 停用）
  section('7) 兑换码');
  r = await api('/api/admin/subscription/redeem-codes', { method: 'POST', token: adminToken, body: { count: 2, planCode: 'monthly', note: 'e2e' } });
  check('管理员生成兑换码', r.status === 200 && r.json.success && r.json.data.codes.length === 2, `${r.status} ${r.text.slice(0, 200)}`);
  const code1 = r.json.data.codes[0].code;
  const code2 = r.json.data.codes[1].code;
  check('兑换码格式 KS-XXXX-...', /^KS(-[A-Z0-9]{4}){4}$/.test(code1), code1);
  const beforeRedeem = await me(tokenA);
  r = await api('/api/subscription/redeem', { method: 'POST', token: tokenA, body: { code: code1.toLowerCase() } });
  check('兑换成功（大小写不敏感）', r.status === 200 && r.json.success === true, `${r.status} ${r.text.slice(0, 200)}`);
  eq('兑换增加 30 天', r.json.data.days, 30);
  const afterRedeem = await me(tokenA);
  inRange('兑换后剩余 ≈ 97 天', afterRedeem.subscription.daysLeft, 96, 97);
  eq('兑换延长到期日 30 天', Math.round((Date.parse(afterRedeem.subscription.periodEnd) - Date.parse(beforeRedeem.subscription.periodEnd)) / DAY_MS), 30);
  r = await api('/api/subscription/redeem', { method: 'POST', token: tokenA, body: { code: code1 } });
  eq('重复兑换 → 409', r.status, 409);
  eq('重复兑换错误码 CODE_USED', r.json && r.json.code, 'CODE_USED');
  r = await api('/api/subscription/redeem', { method: 'POST', token: tokenA, body: { code: 'KS-AAAA-BBBB-CCCC-DDDD' } });
  eq('无效兑换码 → 404', r.status, 404);
  eq('无效兑换码错误码 CODE_INVALID', r.json && r.json.code, 'CODE_INVALID');
  // 兑换码管理：列表 / 停用
  r = await api('/api/admin/subscription/redeem-codes?limit=20', { token: adminToken });
  check('兑换码列表', r.status === 200 && r.json.data.codes.length >= 2 && typeof r.json.data.total === 'number');
  const codeRow = r.json.data.codes.find((c) => c.codePrefix === code2.slice(0, 11));
  check('列表只回前缀不回明文', !!codeRow && !JSON.stringify(r.json.data).includes(code2), JSON.stringify(codeRow));
  r = await api('/api/admin/subscription/redeem-codes/' + (codeRow ? codeRow.id : 0), { method: 'PUT', token: adminToken, body: { status: 'disabled' } });
  check('停用兑换码', r.status === 200 && r.json.data.status === 'disabled', `${r.status} ${r.text.slice(0, 150)}`);
  r = await api('/api/subscription/redeem', { method: 'POST', token: tokenB, body: { code: code2 } });
  eq('停用的兑换码 → 403', r.status, 403);
  eq('停用错误码 CODE_DISABLED', r.json && r.json.code, 'CODE_DISABLED');

  // ⑧ 人工开通 / 撤销
  section('8) 人工开通 / 撤销');
  r = await api('/api/admin/subscription/grant', { method: 'POST', token: adminToken, body: { username: userB, planCode: 'yearly', note: 'e2e 线下收款' } });
  check('人工开通年度订阅', r.status === 200 && r.json.success === true, `${r.status} ${r.text.slice(0, 200)}`);
  eq('人工开通天数 365', r.json.data.days, 365);
  const meB1 = await me(tokenB);
  eq('人工开通后 licensed=true', meB1.licensed, true);
  eq('人工开通套餐 yearly', meB1.subscription.planCode, 'yearly');
  inRange('人工开通剩余 ≈ 365 天', meB1.subscription.daysLeft, 364, 365);
  r = await api('/api/admin/subscription/revoke', { method: 'POST', token: adminToken, body: { userId: idB, reason: 'e2e 退款' } });
  check('人工撤销成功', r.status === 200 && r.json.success === true, `${r.status} ${r.text.slice(0, 200)}`);
  const meB2 = await me(tokenB);
  eq('撤销后 licensed=false', meB2.licensed, false);
  check('撤销后 subscription=null', meB2.subscription === null, JSON.stringify(meB2.subscription));
  check('撤销后 reason 非空', typeof meB2.reason === 'string' && meB2.reason.length > 0, meB2.reason);

  // ⑧-2 后台清理：删订单 / 删兑换码 / 永久开通
  r = await api('/api/subscription/orders', { method: 'POST', token: tokenB, body: { planCode: 'monthly' } });
  check('（后台清理）创建待支付订单', r.status === 200 && r.json.success === true, `${r.status} ${r.text.slice(0, 200)}`);
  const orderDel = r.json.data;
  r = await api('/api/admin/subscription/orders/' + orderDel.id, { method: 'DELETE', token: adminToken });
  check('删除订单成功', r.status === 200 && r.json.success === true, `${r.status} ${r.text.slice(0, 200)}`);
  r = await api('/api/admin/subscription/orders?query=' + encodeURIComponent(orderDel.orderNo), { token: adminToken });
  const rowsAfterOrderDel = (r.json && r.json.data && r.json.data.orders) || [];
  eq('删除后订单检索为空', rowsAfterOrderDel.length, 0);

  // code1 已被 tokenA 使用：后台可检索并删除「已使用」兑换码。
  r = await api('/api/admin/subscription/redeem-codes?limit=100', { token: adminToken });
  const usedCodeRow = ((r.json && r.json.data && r.json.data.codes) || []).find((c) => c.codePrefix === code1.slice(0, 11));
  check('可检索到已使用兑换码', !!usedCodeRow && usedCodeRow.status === 'used', JSON.stringify(usedCodeRow));
  r = await api('/api/admin/subscription/redeem-codes/' + (usedCodeRow ? usedCodeRow.id : 0), { method: 'DELETE', token: adminToken });
  check('删除已使用兑换码成功', r.status === 200 && r.json.success === true, `${r.status} ${r.text.slice(0, 200)}`);
  r = await api('/api/admin/subscription/redeem-codes?limit=100', { token: adminToken });
  const codesAfterDel = (r.json && r.json.data && r.json.data.codes) || [];
  check('删除后兑换码列表不含该码', !codesAfterDel.some((c) => usedCodeRow && c.id === usedCodeRow.id));

  // 永久订阅：仅管理员人工发放（不上架、不发售）。
  r = await api('/api/admin/subscription/grant', { method: 'POST', token: adminToken, body: { username: userB, permanent: true, note: 'e2e 永久' } });
  check('人工开通永久订阅', r.status === 200 && r.json.success === true, `${r.status} ${r.text.slice(0, 200)}`);
  eq('永久订阅天数 36500', r.json.data.days, 36500);
  const meB3 = await me(tokenB);
  eq('永久订阅 licensed=true', meB3.licensed, true);
  eq('永久订阅 planCode=forever', meB3.subscription && meB3.subscription.planCode, 'forever');
  eq('永久订阅 permanent=true', meB3.subscription && meB3.subscription.permanent, true);
  eq('永久订阅到期日 9999-12-31', meB3.subscription && meB3.subscription.periodEnd.slice(0, 10), '9999-12-31');
  // 清理：撤销永久，避免影响后续阶段。
  r = await api('/api/admin/subscription/revoke', { method: 'POST', token: adminToken, body: { userId: idB, reason: 'e2e 清理永久' } });
  check('清理永久订阅', r.status === 200 && r.json.success === true, `${r.status} ${r.text.slice(0, 200)}`);

  // ── 开发者专用：任意用户订阅查询 / 修改到期时间 ──────────────────────────
  // 专用测试账号：不碰 userA（后续阶段要 licensed=true）、不碰 userC（阶段二会置为过期）。
  section('8-3) 开发者专用：查询与修改任意用户订阅');
  const devTok = await login(DEV_USER, DEV_PASS);
  const userD = 'subd_' + SUFFIX;
  const tokenD = await register(userD);
  const idD = (await profile(tokenD)).id;
  r = await api('/api/admin/subscription/user?ref=' + encodeURIComponent(userD), { token: adminToken });
  eq('管理员（rank 2）访问开发者接口 → 403', r.status, 403);
  r = await api('/api/admin/subscription/user?ref=' + encodeURIComponent(userD), { token: tokenD });
  eq('普通用户访问开发者接口 → 403', r.status, 403);
  r = await api('/api/admin/subscription/user?ref=' + encodeURIComponent(userD), { token: devTok });
  check('开发者查询任意用户成功', r.status === 200 && r.json && r.json.success === true,
        `${r.status} ${r.text.slice(0, 120)}`);
  eq('开发者查询：普通用户 isStaff=false', r.json && r.json.data && r.json.data.isStaff, false);
  eq('开发者查询：新用户 subscription=null', r.json && r.json.data && r.json.data.subscription, null);
  r = await api('/api/admin/subscription/user?ref=no_such_user_xyz_123', { token: devTok });
  eq('不存在的用户 → 404', r.status, 404);
  r = await api('/api/admin/subscription/set-period', { method: 'POST', token: devTok,
        body: { ref: userD, addDays: 30, note: 'e2e 加 30 天' } });
  check('开发者设 +30 天', r.status === 200 && r.json && r.json.success === true,
        `${r.status} ${r.text.slice(0, 150)}`);
  const meD1 = await me(tokenD);
  eq('加 30 天后 licensed=true', meD1.licensed, true);
  inRange('加 30 天后 daysLeft ≈ 30', meD1.subscription ? meD1.subscription.daysLeft : 99, 28, 31);
  r = await api('/api/admin/subscription/set-period', { method: 'POST', token: devTok,
        body: { ref: userD, setDays: 5 } });
  check('开发者设为 5 天（覆盖式）', r.status === 200 && r.json && r.json.success === true,
        `${r.status} ${r.text.slice(0, 150)}`);
  const meD2 = await me(tokenD);
  inRange('覆盖式剩余 ≈ 5', meD2.subscription ? meD2.subscription.daysLeft : 99, 4, 6);
  r = await api('/api/admin/subscription/set-period', { method: 'POST', token: devTok,
        body: { ref: userD, periodEnd: new Date(Date.now() + 40 * DAY_MS).toISOString().slice(0, 10) } });
  check('开发者设到期日（绝对日期）', r.status === 200 && r.json && r.json.success === true,
        `${r.status} ${r.text.slice(0, 150)}`);
  const meD3 = await me(tokenD);
  inRange('设到期日剩余 ≈ 40', meD3.subscription ? meD3.subscription.daysLeft : 99, 38, 41);
  r = await api('/api/admin/subscription/set-period', { method: 'POST', token: devTok,
        body: { ref: userD, permanent: true } });
  check('开发者设为永久', r.status === 200 && r.json && r.json.success === true,
        `${r.status} ${r.text.slice(0, 150)}`);
  const meD4 = await me(tokenD);
  eq('开发者设置永久 permanent=true', meD4.subscription && meD4.subscription.permanent, true);
  r = await api('/api/admin/subscription/set-period', { method: 'POST', token: devTok,
        body: { ref: userD, addDays: 5, permanent: true } });
  eq('两种方式同时给 → 400', r.status, 400);
  r = await api('/api/admin/subscription/set-period', { method: 'POST', token: devTok,
        body: { ref: userD } });
  eq('缺参数 → 400', r.status, 400);
  r = await api('/api/admin/subscription/set-period', { method: 'POST', token: adminToken,
        body: { ref: userD, addDays: 7 } });
  eq('管理员调用开发者接口 → 403', r.status, 403);
  // 清理：撤销，保持统计口径干净。
  r = await api('/api/admin/subscription/revoke', { method: 'POST', token: adminToken,
        body: { userId: idD, reason: 'e2e 清理开发者设置' } });
  check('清理测试账号订阅', r.status === 200 && r.json.success === true, `${r.status} ${r.text.slice(0, 80)}`);

  // ⑨ 后台设置：紧急回滚总闸立即生效
  section('9) 后台设置（subscription_enforced 立即生效）');
  r = await api('/api/admin/settings', { token: adminToken });
  const settings = (r.json && r.json.data) || {};
  check('ADMIN_SETTING_KEYS 含 subscription_enforced', Object.prototype.hasOwnProperty.call(settings, 'subscription_enforced'), Object.keys(settings).join(','));
  eq('subscription_enforced 种子值 1', settings.subscription_enforced, '1');
  check('ADMIN_SETTING_KEYS 含 subscription_trial_days', Object.prototype.hasOwnProperty.call(settings, 'subscription_trial_days'));
  eq('subscription_trial_days 种子值 7', settings.subscription_trial_days, '7');
  check('ADMIN_SETTING_KEYS 含 subscription_trial_enabled', Object.prototype.hasOwnProperty.call(settings, 'subscription_trial_enabled'));
  r = await api('/api/admin/settings', { method: 'PUT', token: adminToken, body: { subscription_enforced: '0' } });
  eq('写入 subscription_enforced=0', r.status, 200);
  eq('收到回滚开关后 licensed 立即 true', (await me(tokenB)).licensed, true);
  const meRollback = await me(tokenB);
  check('回滚时 entitlement.enforced=false（客户端据此放行）', meRollback.enforced === false, JSON.stringify(meRollback.enforced));
  r = await api('/api/admin/settings', { method: 'PUT', token: adminToken, body: { subscription_enforced: '1' } });
  eq('恢复订阅强制后 licensed 立即 false', (await me(tokenB)).licensed, false);

  // ⑩ 管理统计 / 订单 / 套餐改价
  section('10) 管理统计 / 订单 / 套餐');
  r = await api('/api/admin/subscription/stats', { token: adminToken });
  const stats = (r.json && r.json.data) || {};
  check('统计：activeSubscriptions ≥ 1', stats.activeSubscriptions >= 1, String(stats.activeSubscriptions));
  inRange('统计：30 天收入 ≥ 5600 分', stats.subscriptionRevenue30dCents, 5600, 1000000);
  eq('统计：sandbox=true', stats.sandbox, true);
  r = await api('/api/admin/subscription/orders?status=paid&limit=50', { token: adminToken });
  check('后台订单检索', r.status === 200 && r.json.data.total >= 2 && r.json.data.orders.every((o) => o.status === 'paid'), JSON.stringify(r.json && r.json.data && r.json.data.total));
  check('后台订单带用户名', r.json.data.orders.some((o) => o.username === userA));
  r = await api('/api/admin/subscription/orders?query=' + encodeURIComponent(userA), { token: adminToken });
  check('后台订单按用户名查询', r.json.data.orders.length >= 1 && r.json.data.orders.every((o) => o.username === userA));
  const adminStatsLegacy = await api('/api/stats', { token: adminToken });
  check('/api/stats 汇总含 activeSubscriptions', adminStatsLegacy.json.data.activeSubscriptions >= 1);

  r = await api('/api/admin/subscription/plans/monthly', { method: 'PUT', token: adminToken, body: { priceCents: 2900, badge: 'e2e' } });
  check('改价成功', r.status === 200 && r.json.data.priceCents === 2900, `${r.status} ${r.text.slice(0, 200)}`);
  r = await api('/api/subscription/orders', { method: 'POST', token: tokenA, body: { planCode: 'monthly' } });
  eq('改价只影响新订单（新单 2900）', r.json.data.amountCents, 2900);
  r = await api('/api/admin/subscription/plans/monthly', { method: 'PUT', token: adminToken, body: { priceCents: 2800, badge: '' } });
  check('恢复价格', r.status === 200 && r.json.data.priceCents === 2800);

  // ⑪ 卡密登录：带天数卡密转入订阅（source=key）
  section('11) 卡密登录 → 订阅（source=key）');
  r = await api('/api/keys', { method: 'POST', token: adminToken, body: { count: 1, days: 30, level: 'vip' } });
  check('生成 30 天会员卡密', r.status === 200 && r.json.success && r.json.data.length === 1, `${r.status} ${r.text.slice(0, 200)}`);
  const keyCode = r.json.data[0];
  r = await api('/api/auth/key-login', { method: 'POST', body: { key: keyCode } });
  check('卡密登录成功', r.status === 200 && r.json.success === true, `${r.status} ${r.text.slice(0, 200)}`);
  const keyEnt = r.json.data.entitlement;
  eq('卡密登录后 licensed=true', keyEnt.licensed, true);
  eq('卡密开通 source=key', keyEnt.subscription && keyEnt.subscription.source, 'key');
  inRange('卡密 30 天', keyEnt.subscription && keyEnt.subscription.daysLeft, 29, 30);
  eq('卡密已标记 used', (await api('/api/keys', { token: adminToken })).json.data.find((k) => k.key_code === keyCode).status, 'used');

  // ⑱ 报文体加密（AES-256-GCM）：服务端 optional 灰度，旧客户端明文仍可用
  section('18) API 报文体加密（AES-256-GCM）');
  const hsEnc = await api('/api/v2/client/handshake', { method: 'POST', body: {} });
  check('握手宣告 A256GCM', hsEnc.json && hsEnc.json.data && hsEnc.json.data.enc
    && hsEnc.json.data.enc.alg === 'A256GCM', JSON.stringify(hsEnc.json && hsEnc.json.data));
  eq('握手宣告 required=false（optional 灰度）', hsEnc.json && hsEnc.json.data.enc.required, false);

  let er = await encryptedRequest('GET', '/api/v2/subscription/me', tokenA, '');
  r = await api('/api/v2/subscription/me', { headers: er.headers });
  check('加密 GET 返回 GCM 信封', r.status === 200 && r.json && r.json.enc === 'A256GCM'
    && typeof r.json.iv === 'string' && typeof r.json.data === 'string', `status=${r.status} body=${r.text.slice(0, 160)}`);
  let dec = null;
  try { dec = JSON.parse(encOpen(er.keys.s2c, r.json).toString('utf8')); } catch { dec = null; }
  check('加密响应可解密', !!dec, r.text.slice(0, 160));
  check('解密后业务数据正确', dec && dec.success === true && dec.data && dec.data.licensed === true,
    JSON.stringify(dec && dec.data && { success: dec.success, licensed: dec.data.licensed }));

  er = await encryptedRequest('POST', '/api/v2/subscription/redeem', tokenA, JSON.stringify({ code: 'KS-AAAA-BBBB-CCCC-DDDD' }));
  r = await api('/api/v2/subscription/redeem', { method: 'POST', headers: er.headers, rawBody: er.wireBody });
  check('加密 POST 返回 GCM 信封', r.status === 404 && r.json && r.json.enc === 'A256GCM',
    `status=${r.status} body=${r.text.slice(0, 160)}`);
  dec = null;
  try { dec = JSON.parse(encOpen(er.keys.s2c, r.json).toString('utf8')); } catch { dec = null; }
  eq('加密请求体被正确解析（无效码 404）', dec && dec.code, 'CODE_INVALID');

  // 篡改密文：签名对**篡改后的字节**重新计算（模拟持有合法签名但改包的中间人），
  // 必须由 GCM 认证标签拒绝，而不是靠签名。
  er = await encryptedRequest('POST', '/api/v2/subscription/redeem', tokenA, JSON.stringify({ code: 'KS-AAAA-BBBB-CCCC-DDDD' }));
  const tampered = JSON.parse(er.wireBody);
  const tamperedData = Buffer.from(tampered.data, 'base64');
  tamperedData[0] ^= 0x01;
  tampered.data = tamperedData.toString('base64');
  const tamperedWire = JSON.stringify(tampered);
  const tamperedHeaders = encSignedHeaders('POST', '/api/v2/subscription/redeem', tokenA, er.sid, er.secret, tamperedWire);
  r = await api('/api/v2/subscription/redeem', { method: 'POST', headers: tamperedHeaders, rawBody: tamperedWire });
  eq('篡改密文 → 400', r.status, 400);
  eq('篡改密文错误码 ENC_INVALID', r.json && r.json.code, 'ENC_INVALID');

  // 兼容性：optional 模式下明文 v2 / 公开接口都不能被影响。
  const shPlain = await signedHeaders('GET', '/api/v2/subscription/me', tokenA, '');
  r = await api('/api/v2/subscription/me', { headers: shPlain });
  check('optional：明文 v2 仍可用（旧客户端兼容）', r.status === 200 && r.json && r.json.success === true && !r.json.enc);
  r = await api('/api/subscription/plans');
  check('optional：公开套餐接口保持明文', r.status === 200 && r.json && !r.json.enc && Array.isArray(r.json.data));

  return ctx;
}

// ═══════════════════════════════════════════════════════════════════════
// 阶段二：重启后旧 VIP 迁移 + 到期判定
// ═══════════════════════════════════════════════════════════════════════
async function phase2(ctx, legacy) {
  section('12) 旧 VIP 迁移（重启后）');
  const tokenLegacy = await login(legacy.legacyName, legacy.legacyPass);
  const meLegacy = await me(tokenLegacy);
  eq('迁移后 licensed=true', meLegacy.licensed, true);
  eq('迁移来源 source=legacy', meLegacy.subscription && meLegacy.subscription.source, 'legacy');
  eq('迁移套餐 planCode=legacy', meLegacy.subscription && meLegacy.subscription.planCode, 'legacy');
  inRange('迁移保留原到期日 ≈ 45 天', meLegacy.subscription && meLegacy.subscription.daysLeft, 44, 45);
  check('旧字段 legacy.vipExpireAt 仍回填', !!meLegacy.legacy && !!meLegacy.legacy.vipExpireAt);

  section('13) 订阅到期判定');
  const meExpired = await me(ctx.tokenC);
  eq('已到期 licensed=false', meExpired.licensed, false);
  eq('已到期 subscription.daysLeft=0', meExpired.subscription && meExpired.subscription.daysLeft, 0);
  check('已到期 reason 提示续费', typeof meExpired.reason === 'string' && meExpired.reason.includes('到期'), meExpired.reason);
  eq('已到期用户不能领试用（曾订阅过）', meExpired.trial.eligible, false);

  // 迁移幂等：再次重启（阶段三）后仍只有一条 legacy 订阅 —— 阶段三结束用库文件断言。
}

// ═══════════════════════════════════════════════════════════════════════
// 阶段三：沙箱关闭
// ═══════════════════════════════════════════════════════════════════════
async function phase3(ctx) {
  section('14) 沙箱关闭（生产口径）');
  let r = await api('/api/subscription/plans');
  eq('plans.meta.sandbox=false', r.json.meta && r.json.meta.sandbox, false);
  r = await api('/api/admin/subscription/stats', { token: ctx.adminToken });
  eq('统计 sandbox=false', r.json.data.sandbox, false);
  r = await api('/api/subscription/orders', { method: 'POST', token: ctx.tokenA, body: { planCode: 'monthly' } });
  eq('沙箱关闭后下单 → 503', r.status, 503);
  eq('沙箱关闭错误码 PAYMENT_DISABLED', r.json && r.json.code, 'PAYMENT_DISABLED');
}

// ═══════════════════════════════════════════════════════════════════════
// 阶段四：爱发电（Afdian）真实支付通道
// ═══════════════════════════════════════════════════════════════════════
async function phase4(ctx, startPhase) {
  section('16) 爱发电支付（真实渠道）');
  // 沙箱关闭 + 爱发电众筹通道开启 → 默认/指定 provider=afdian 的订单可创建。
  await startPhase({ PAYMENT_SANDBOX: '0', PAYMENT_AFDIAN_ENABLED: '1', PAYMENT_AFDIAN_CAMPAIGN_ID: 'ks_e2e_camp' });

  let r = await api('/api/subscription/plans');
  eq('plans.meta.sandbox=false', r.json.meta && r.json.meta.sandbox, false);
  check('plans.meta.paymentMethods.afdian=true', !!(r.json.meta && r.json.meta.paymentMethods && r.json.meta.paymentMethods.afdian), JSON.stringify(r.json.meta && r.json.meta.paymentMethods));

  r = await api('/api/admin/subscription/stats', { token: ctx.adminToken });
  check('统计 paymentMethods.afdian=true', !!(r.json.data.paymentMethods && r.json.data.paymentMethods.afdian), JSON.stringify(r.json.data.paymentMethods));
  check('统计 paymentEnabled=true（有真实通道可用）', r.json.data.paymentEnabled === true, String(r.json.data.paymentEnabled));

  // userC 在阶段二已把订阅置为过期 → 处于不可订阅状态，适合作为下单目标。
  r = await api('/api/subscription/orders', { method: 'POST', token: ctx.tokenC, body: { planCode: 'monthly', provider: 'afdian' } });
  check('爱发电下单成功', r.status === 200 && r.json && r.json.success === true, `${r.status} ${r.text.slice(0, 200)}`);
  const orderAfdian = (r.json && r.json.data) || {};
  eq('订单 provider=afdian', orderAfdian.provider, 'afdian');
  eq('订单金额由服务端按套餐计算', orderAfdian.amountCents, 2800);
  check('返回 payUrl', typeof orderAfdian.payUrl === 'string' && /\/pay\/[0-9a-f]{64}$/.test(orderAfdian.payUrl), orderAfdian.payUrl);
  const payPathAfdian = new URL(orderAfdian.payUrl).pathname;
  const payTokenAfdian = payPathAfdian.split('/').pop();

  // 支付页（公开 HTML）：指向爱发电项目 + 不出现沙箱按钮。
  r = await api(payPathAfdian);
  check('支付页可公开访问（爱发电）', r.status === 200 && /text\/html/.test(r.headers.get('content-type') || ''), `status=${r.status}`);
  check('支付页展示爱发电项目与链接', r.text.includes('爱发电') && r.text.includes('ks_e2e_camp'), r.text.slice(0, 200));
  check('支付页不展示沙箱按钮', !r.text.includes('完成沙箱支付'), r.text.slice(0, 200));

  // 管理员确认爱发电订单支付成功 → 订阅开通。
  r = await api('/api/v2/admin/subscription/orders/' + orderAfdian.id + '/pay', { method: 'POST', token: ctx.adminToken, body: { providerTxn: 'AFD-e2e1' } });
  check('管理员确认爱发电支付成功', r.status === 200 && r.json && r.json.success === true, `${r.status} ${r.text.slice(0, 200)}`);
  eq('确认后订单状态 paid', r.json && r.json.data && r.json.data.order && r.json.data.order.status, 'paid');
  const meC = await me(ctx.tokenC);
  eq('确认后 licensed=true', meC.licensed, true);
  eq('确认后订阅来源 source=order', meC.subscription && meC.subscription.source, 'order');

  // 幂等：已 paid 的订单不能重复确认。
  r = await api('/api/v2/admin/subscription/orders/' + orderAfdian.id + '/pay', { method: 'POST', token: ctx.adminToken, body: { providerTxn: 'AFD-e2e2' } });
  eq('重复确认 → 409', r.status, 409);
  eq('重复确认错误码 ORDER_ALREADY_PAID', r.json && r.json.code, 'ORDER_ALREADY_PAID');

  // ── 爱发电 Webhook：支付成功回调（status=2）→ 自动确认订单并开通订阅 ──
  r = await api('/api/subscription/orders', { method: 'POST', token: ctx.tokenC, body: { planCode: 'monthly', provider: 'afdian' } });
  check('（Webhook）再次下单成功', r.status === 200 && r.json && r.json.success === true, `${r.status} ${r.text.slice(0, 200)}`);
  const orderHook = (r.json && r.json.data) || {};
  check('（Webhook）订单 provider=afdian', orderHook.provider === 'afdian', JSON.stringify(orderHook.provider));
  check('（Webhook）订单号可作为 custom_order_id', typeof orderHook.orderNo === 'string' && orderHook.orderNo.length > 0, String(orderHook.orderNo));

  r = await api('/api/v2/afdian/webhook', {
    method: 'POST',
    body: {
      ec: 200,
      em: 'ok',
      data: {
        type: 'order',
        order: {
          out_trade_no: 'AFD-WEBHOOK-TXN-2',
          custom_order_id: orderHook.orderNo,
          user_id: 'afdian_user_2',
          plan_id: 'afdian_plan_2',
          month: 1,
          total_amount: '28.00',
          show_amount: '28.00',
          status: 2,
          remark: '',
          redeem_id: '',
          product_type: 0,
          discount: '0.00',
        },
        sign: '',
      },
    },
  });
  check('（Webhook）回调返回 ec=200', r.status === 200 && r.json && r.json.ec === 200, `${r.status} ${r.text.slice(0, 200)}`);

  r = await api('/api/v2/admin/subscription/orders?query=' + encodeURIComponent(orderHook.orderNo), { token: ctx.adminToken });
  const hookOrders = (r.json && r.json.data && Array.isArray(r.json.data.orders)) ? r.json.data.orders : [];
  const hookRow = hookOrders.find((x) => x && x.orderNo === orderHook.orderNo) || null;
  check('（Webhook）订单已自动变为 paid', !!hookRow && hookRow.status === 'paid', JSON.stringify(hookRow && hookRow.status));

  // 幂等：重复推送同一订单不报错（仍回 ec=200，不重复开通）。
  r = await api('/api/v2/afdian/webhook', {
    method: 'POST',
    body: { ec: 200, em: 'ok', data: { type: 'order', order: { out_trade_no: 'AFD-WEBHOOK-TXN-2', custom_order_id: orderHook.orderNo, user_id: 'afdian_user_2', plan_id: 'afdian_plan_2', month: 1, total_amount: '28.00', status: 2 }, sign: '' } },
  });
  check('（Webhook）重复回调幂等 ec=200', r.status === 200 && r.json && r.json.ec === 200, `${r.status} ${r.text.slice(0, 200)}`);

  // ── 爱发电 Webhook 验签（生产模式）：配置公钥后必须带有效 RSA-SHA256 签名 ──
  section('17) 爱发电 Webhook 验签');
  const keyPair = crypto.generateKeyPairSync('rsa', { modulusLength: 2048 });
  const pubPem = keyPair.publicKey.export({ type: 'spki', format: 'pem' });
  await startPhase({
    PAYMENT_SANDBOX: '0', PAYMENT_AFDIAN_ENABLED: '1', PAYMENT_AFDIAN_CAMPAIGN_ID: 'ks_e2e_camp',
    PAYMENT_AFDIAN_WEBHOOK_PUBLIC_KEY: pubPem,
  });

  r = await api('/api/subscription/orders', { method: 'POST', token: ctx.tokenC, body: { planCode: 'monthly', provider: 'afdian' } });
  check('（验签）下单成功', r.status === 200 && r.json && r.json.success === true, `${r.status} ${r.text.slice(0, 200)}`);
  const orderSig = (r.json && r.json.data) || {};
  const sigOrder = {
    out_trade_no: 'AFD-WEBHOOK-SIG-3',
    custom_order_id: orderSig.orderNo,
    user_id: 'afdian_user_3',
    plan_id: 'afdian_plan_3',
    month: 1,
    total_amount: '28.00',
    status: 2,
  };
  const signStr = [sigOrder.out_trade_no, sigOrder.user_id, sigOrder.plan_id, sigOrder.total_amount].join('');

  // 错误签名：平台判定失败（ec != 200），订单保持 pending。
  r = await api('/api/v2/afdian/webhook', {
    method: 'POST',
    body: { ec: 200, em: 'ok', data: { type: 'order', order: sigOrder, sign: 'AAAA' } },
  });
  eq('（验签）错误签名 → ec=400005', r.json && r.json.ec, 400005);
  r = await api('/api/v2/admin/subscription/orders?query=' + encodeURIComponent(orderSig.orderNo), { token: ctx.adminToken });
  const sigRowsBad = (r.json && r.json.data && r.json.data.orders) || [];
  const sigRowBad = sigRowsBad.find((x) => x && x.orderNo === orderSig.orderNo);
  eq('（验签）错误签名不确认订单', sigRowBad && sigRowBad.status, 'pending');

  // 签名有效但实付低于订单金额：不自动开通（防止改选低价档位套取订阅）。
  const underOrder = Object.assign({}, sigOrder, { total_amount: '0.01' });
  const underSignStr = [underOrder.out_trade_no, underOrder.user_id, underOrder.plan_id, underOrder.total_amount].join('');
  const underSign = crypto.sign('sha256', Buffer.from(underSignStr, 'utf8'), keyPair.privateKey).toString('base64');
  r = await api('/api/v2/afdian/webhook', {
    method: 'POST',
    body: { ec: 200, em: 'ok', data: { type: 'order', order: underOrder, sign: underSign } },
  });
  check('（验签）金额不足 → ec=200（不重试）', r.status === 200 && r.json && r.json.ec === 200, `${r.status} ${r.text.slice(0, 200)}`);
  r = await api('/api/v2/admin/subscription/orders?query=' + encodeURIComponent(orderSig.orderNo), { token: ctx.adminToken });
  const sigRowsUnder = (r.json && r.json.data && r.json.data.orders) || [];
  const sigRowUnder = sigRowsUnder.find((x) => x && x.orderNo === orderSig.orderNo);
  eq('（验签）金额不足不确认订单', sigRowUnder && sigRowUnder.status, 'pending');

  // 正确签名：ec=200 且订单自动变为 paid。
  const goodSign = crypto.sign('sha256', Buffer.from(signStr, 'utf8'), keyPair.privateKey).toString('base64');
  r = await api('/api/v2/afdian/webhook', {
    method: 'POST',
    body: { ec: 200, em: 'ok', data: { type: 'order', order: sigOrder, sign: goodSign } },
  });
  check('（验签）正确签名 → ec=200', r.status === 200 && r.json && r.json.ec === 200, `${r.status} ${r.text.slice(0, 200)}`);
  r = await api('/api/v2/admin/subscription/orders?query=' + encodeURIComponent(orderSig.orderNo), { token: ctx.adminToken });
  const sigRows = (r.json && r.json.data && r.json.data.orders) || [];
  const sigRow = sigRows.find((x) => x && x.orderNo === orderSig.orderNo);
  eq('（验签）正确签名自动确认订单', sigRow && sigRow.status, 'paid');
}

// ═══════════════════════════════════════════════════════════════════════
// 阶段四·补：爱发电「兑换码核销」订单（total_amount=0 / show_amount=原价）
//            + 无法自动开通时自动补发兑换码并私信买家
// ═══════════════════════════════════════════════════════════════════════
async function phase4b(ctx, startPhase) {
  const http = require('http');
  section('18) 爱发电兑换码订单 / 自动补发兑换码');

  // 假的爱发电开放 API：只接 /api/open/send-msg 与 /api/open/query-order，记录私信并校验签名。
  const sentMsgs = [];
  const queryOrders = []; // 2026-12-29：给「自动对账补单」测试用的 query-order 返回列表
  const mockApi = http.createServer((req, res) => {
    let raw = '';
    req.on('data', (c) => { raw += c; });
    req.on('end', () => {
      let body = null; try { body = JSON.parse(raw); } catch { body = null; }
      const apiToken = 'e2e-afdian-token';
      let signOk = false;
      let params = null;
      if (body && typeof body.params === 'string') {
        try { params = JSON.parse(body.params); } catch { params = null; }
        const expect = crypto.createHash('md5')
          .update(apiToken + 'params' + body.params + 'ts' + body.ts + 'user_id' + body.user_id).digest('hex');
        signOk = body.sign === expect && body.user_id === 'e2e-afdian-api-user';
      }
      if (req.url === '/api/open/send-msg' && req.method === 'POST') {
        sentMsgs.push({ signOk, params });
        res.writeHead(200, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify(signOk ? { ec: 200, em: 'ok' } : { ec: 400001, em: 'sign error' }));
        return;
      }
      if (req.url === '/api/open/query-order' && req.method === 'POST') {
        const list = signOk ? queryOrders.slice() : [];
        res.writeHead(200, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify(signOk
          ? { ec: 200, em: '', data: { list, total_count: list.length, total_page: 1 } }
          : { ec: 400001, em: 'sign error', data: { list: [], total_count: 0, total_page: 1 } }));
        return;
      }
      res.writeHead(404); res.end('not found');
    });
  });
  const mockPort = await freePort();
  await new Promise((resolve) => mockApi.listen(mockPort, '127.0.0.1', resolve));

  try {
    await startPhase({
      PAYMENT_SANDBOX: '0', PAYMENT_AFDIAN_ENABLED: '1', PAYMENT_AFDIAN_CAMPAIGN_ID: 'ks_e2e_camp',
      PAYMENT_AFDIAN_API_BASE: `http://127.0.0.1:${mockPort}`,
      PAYMENT_AFDIAN_API_USER_ID: 'e2e-afdian-api-user',
      PAYMENT_AFDIAN_API_TOKEN: 'e2e-afdian-token',
    });
    const adminAfdianOrders = async (status) => {
      const rr = await api('/api/v2/admin/subscription/afdian-orders?limit=200' + (status ? '&status=' + status : ''), { token: ctx.adminToken });
      return (rr.json && rr.json.data) || [];
    };
    const redeemOrder = (over) => ({
      ec: 200, em: 'ok',
      data: { type: 'order', sign: '', order: Object.assign({
        out_trade_no: '', custom_order_id: '', user_id: '', user_name: '', plan_id: 'plan_month',
        plan_title: 'KunClient 订阅一个月', total_amount: '0.00', show_amount: '38.00', status: 2, remark: '',
        redeem_id: 'redeem_e2e', product_type: 1, discount: '0.00',
        sku_detail: [{ sku_id: 'plan_month', price: '38.00', name: 'KunClient 订阅一个月' }],
      }, over || {}) },
    });

    // ① 未认到账号的兑换码核销订单：金额按原价 38 元记，自动补发兑换码 + 私信买家。
    const txn1 = 'AFD-REDEEM-FALLBACK-' + SUFFIX;
    let r = await api('/api/v2/afdian/webhook', {
      method: 'POST', body: redeemOrder({ out_trade_no: txn1, user_id: 'afdian_buyer_x1', user_name: '路人甲' }),
    });
    check('（兑换码）待认领 webhook ec=200', r.status === 200 && r.json && r.json.ec === 200, `${r.status} ${r.text.slice(0, 200)}`);
    let rec1 = (await adminAfdianOrders('unclaimed')).find((x) => x.outTradeNo === txn1);
    check('（兑换码）待认领订单金额按原价记 38 元（不是 0）', rec1 && rec1.amountCents === 3800, JSON.stringify(rec1 && rec1.amountCents));
    check('（兑换码）自动补发了兑换码', !!rec1 && /^KS-/.test(rec1.redeemCode || ''), String(rec1 && rec1.redeemCode));
    eq('（兑换码）自动私信发送成功 deliveryStatus=sent', rec1 && rec1.deliveryStatus, 'sent');
    check('（兑换码）假爱发电 API 收到私信、收件人=买家且签名正确',
      sentMsgs.length === 1 && sentMsgs[0].signOk && sentMsgs[0].params && sentMsgs[0].params.recipient === 'afdian_buyer_x1',
      JSON.stringify(sentMsgs).slice(0, 300));
    check('（兑换码）私信内容包含兑换码', !!(sentMsgs[0] && sentMsgs[0].params && rec1 && sentMsgs[0].params.content.includes(rec1.redeemCode)));

    // 同一订单重复推送：不重复发码、不重复私信。
    r = await api('/api/v2/afdian/webhook', {
      method: 'POST', body: redeemOrder({ out_trade_no: txn1, user_id: 'afdian_buyer_x1', user_name: '路人甲' }),
    });
    eq('（防重发）重复推送仍回 ec=200', r.json && r.json.ec, 200);
    eq('（防重发）重复推送不重发私信', sentMsgs.length, 1);

    // 买家拿私信里的兑换码兑换 → 开通 30 天，同时爱发电订单自动变为已认领。
    const userCode = 'afdcode_' + SUFFIX;
    const tokenCode = await register(userCode);
    const idCode = (await profile(tokenCode)).id;
    r = await api('/api/subscription/redeem', { method: 'POST', token: tokenCode, body: { code: rec1 ? rec1.redeemCode : '' } });
    check('（兑换码）补发码可正常兑换', r.status === 200 && r.json && r.json.success === true, `${r.status} ${r.text.slice(0, 200)}`);
    eq('（兑换码）兑换增加 30 天', r.json && r.json.data && r.json.data.days, 30);
    eq('（兑换码）兑换后 licensed=true', (await me(tokenCode)).licensed, true);
    rec1 = (await adminAfdianOrders('claimed')).find((x) => x.outTradeNo === txn1);
    check('（兑换码）兑换后爱发电订单变为已认领并记上账号', !!rec1 && rec1.status === 'claimed' && rec1.userId === idCode,
      JSON.stringify(rec1 && { status: rec1.status, userId: rec1.userId, want: idCode }));

    // ② 客户端先下了单（S…）+ 同一档位：用爱发电兑换码付款（total=0 / show=38）→ 原订单补成 paid、金额 38。
    r = await api('/api/subscription/orders', { method: 'POST', token: ctx.tokenC, body: { planCode: 'monthly', provider: 'afdian' } });
    check('（兑换码）原订单创建成功', r.status === 200 && r.json && r.json.success === true, `${r.status} ${r.text.slice(0, 200)}`);
    const ordC = (r.json && r.json.data) || {};
    const txn2 = 'AFD-REDEEM-MATCH-' + SUFFIX;
    r = await api('/api/v2/afdian/webhook', {
      method: 'POST',
      body: redeemOrder({ out_trade_no: txn2, custom_order_id: ordC.orderNo, user_id: 'afdian_c2' }),
    });
    check('（兑换码）原订单匹配 webhook ec=200', r.status === 200 && r.json && r.json.ec === 200, `${r.status} ${r.text.slice(0, 200)}`);
    r = await api('/api/v2/admin/subscription/orders?query=' + encodeURIComponent(ordC.orderNo), { token: ctx.adminToken });
    const ordCAfter = ((r.json && r.json.data && r.json.data.orders) || []).find((x) => x && x.orderNo === ordC.orderNo);
    eq('（兑换码）原订单状态变为 paid', ordCAfter && ordCAfter.status, 'paid');
    eq('（兑换码）原订单金额改为 38 元', ordCAfter && ordCAfter.amountCents, 3800);

    // ③ 备注没写但爱发电买家昵称 = 平台用户名：也能自动认人开通（38 元正常实付）。
    const uname3 = 'afdname_' + SUFFIX;
    const token3 = await register(uname3);
    const id3 = (await profile(token3)).id;
    const txn3 = 'AFD-NAME-MATCH-' + SUFFIX;
    r = await api('/api/v2/afdian/webhook', {
      method: 'POST',
      body: redeemOrder({
        out_trade_no: txn3, user_id: 'afdian_name_u3', user_name: uname3, remark: '',
        total_amount: '38.00', show_amount: '38.00', redeem_id: '', product_type: 0,
      }),
    });
    check('（买家昵称）webhook ec=200', r.status === 200 && r.json && r.json.ec === 200, `${r.status} ${r.text.slice(0, 200)}`);
    const rec3 = (await adminAfdianOrders('claimed')).find((x) => x.outTradeNo === txn3);
    check('（买家昵称）自动认到账号并开通', !!rec3 && rec3.status === 'claimed' && rec3.userId === id3,
      JSON.stringify(rec3 && { status: rec3.status, userId: rec3.userId, want: id3 }));
    eq('（买家昵称）用户 licensed=true', (await me(token3)).licensed, true);

    // ④ 防白嫖：未认到账号的 0.01 元欠费单（无兑换码）不能补发兑换码。
    const txn4 = 'AFD-UNDERPAY-' + SUFFIX;
    r = await api('/api/v2/afdian/webhook', {
      method: 'POST',
      body: redeemOrder({
        out_trade_no: txn4, user_id: 'afdian_under_u4', user_name: '路人乙', remark: '',
        total_amount: '0.01', show_amount: '0.01', redeem_id: '', product_type: 0,
      }),
    });
    check('（防白嫖）欠费单 webhook ec=200', r.status === 200 && r.json && r.json.ec === 200, `${r.status} ${r.text.slice(0, 200)}`);
    const rec4 = (await adminAfdianOrders('unclaimed')).find((x) => x.outTradeNo === txn4);
    check('（防白嫖）欠费单不补发兑换码', !!rec4 && rec4.amountCents === 1 && !rec4.redeemCode,
      JSON.stringify(rec4 && { amountCents: rec4.amountCents, redeemCode: rec4.redeemCode }));
    eq('（防白嫖）假 API 没收到多余私信', sentMsgs.length, 1);

    // ⑤ 自动对账补单（Webhook 掉单兜底）：query-order 返回未入库的已支付订单 → 自动补入账/发码。
    const txn5 = 'AFD-RECONCILE-' + SUFFIX;
    queryOrders.length = 0;
    queryOrders.push({
      out_trade_no: txn5, custom_order_id: '', user_id: 'afdian_recon_u5', user_name: '路人丙',
      plan_id: 'plan_month', plan_title: 'KunClient 订阅一个月', total_amount: '0.00', show_amount: '38.00',
      status: 2, remark: '', redeem_id: 'redeem_recon', product_type: 1, discount: '0.00',
      sku_detail: [{ sku_id: 'plan_month', price: '38.00', count: 1, name: 'KunClient 订阅一个月' }],
      create_time: Math.floor(Date.now() / 1000) - 60,
    });
    r = await api('/api/v2/admin/subscription/afdian-orders/sync', { method: 'POST', token: ctx.adminToken, body: {} });
    check('（对账补单）同步接口成功', r.status === 200 && r.json && r.json.success === true, `${r.status} ${r.text.slice(0, 200)}`);
    check('（对账补单）补处理 ≥1 笔', !!(r.json && r.json.data && r.json.data.processed >= 1), JSON.stringify(r.json && r.json.data));
    const rec5 = (await adminAfdianOrders('unclaimed')).find((x) => x.outTradeNo === txn5);
    check('（对账补单）掉单自动入账 38 元 + 生成兑换码 + 私信成功',
      !!rec5 && rec5.amountCents === 3800 && /^KS-/.test(rec5.redeemCode || '') && rec5.deliveryStatus === 'sent',
      JSON.stringify(rec5 && { amount: rec5.amountCents, code: rec5.redeemCode, delivery: rec5.deliveryStatus }));
    check('（对账补单）私信发给掉单买家且含兑换码',
      sentMsgs.length === 2 && sentMsgs[1].params && sentMsgs[1].params.recipient === 'afdian_recon_u5'
        && !!rec5 && sentMsgs[1].params.content.includes(rec5.redeemCode),
      JSON.stringify(sentMsgs.map((m) => m.params && m.params.recipient)));
    // 再同步一次：幂等，不重复发私信。
    r = await api('/api/v2/admin/subscription/afdian-orders/sync', { method: 'POST', token: ctx.adminToken, body: {} });
    eq('（对账补单）重复同步不重复私信', sentMsgs.length, 2);
  } finally {
    try { mockApi.close(); } catch { /* ignore */ }
  }
}

// 阶段四·补 2：没配爱发电 API Token 时 —— 兑换码照发（控制台可见），用户可用「凭订单号认领」直接拿到权益。
async function phase4c(ctx, startPhase) {
  section('18b) 未配置爱发电 API Token：兑换码补发 + 订单号认领');
  await startPhase({
    PAYMENT_SANDBOX: '0', PAYMENT_AFDIAN_ENABLED: '1', PAYMENT_AFDIAN_CAMPAIGN_ID: 'ks_e2e_camp',
    PAYMENT_AFDIAN_API_BASE: '', PAYMENT_AFDIAN_API_USER_ID: '', PAYMENT_AFDIAN_API_TOKEN: '',
  });
  const txn = 'AFD-REDEEM-NOTOKEN-' + SUFFIX;
  let r = await api('/api/v2/afdian/webhook', {
    method: 'POST',
    body: {
      ec: 200, em: 'ok',
      data: { type: 'order', sign: '', order: {
        out_trade_no: txn, custom_order_id: '', user_id: 'afdian_buyer_x9', user_name: '无昵称',
        plan_id: 'plan_month', plan_title: 'KunClient 订阅一个月', total_amount: '0.00', show_amount: '38.00',
        status: 2, remark: '', redeem_id: 'redeem_e2e9', product_type: 1,
      } },
    },
  });
  check('（无 Token）webhook ec=200', r.status === 200 && r.json && r.json.ec === 200, `${r.status} ${r.text.slice(0, 200)}`);
  r = await api('/api/v2/admin/subscription/afdian-orders?status=unclaimed&limit=200', { token: ctx.adminToken });
  const rec = ((r.json && r.json.data) || []).find((x) => x.outTradeNo === txn);
  check('（无 Token）仍自动生成兑换码', !!rec && /^KS-/.test(rec.redeemCode || ''), String(rec && rec.redeemCode));
  eq('（无 Token）deliveryStatus=unconfigured', rec && rec.deliveryStatus, 'unconfigured');

  // 买家后来在客户端「凭订单号认领」→ 直接核销之前补发的兑换码并开通，不会重复发权益。
  const uname4 = 'afdclaim_' + SUFFIX;
  const token4 = await register(uname4);
  r = await api('/api/subscription/afdian/claim', { method: 'POST', token: token4, body: { orderNo: txn } });
  check('（无 Token）凭订单号认领成功', r.status === 200 && r.json && r.json.success === true, `${r.status} ${r.text.slice(0, 200)}`);
  eq('（无 Token）认领后 licensed=true', (await me(token4)).licensed, true);
  r = await api('/api/v2/admin/subscription/afdian-orders?status=claimed&limit=200', { token: ctx.adminToken });
  const recAfter = ((r.json && r.json.data) || []).find((x) => x.outTradeNo === txn);
  eq('（无 Token）认领后订单 status=claimed', recAfter && recAfter.status, 'claimed');
}

// 阶段四·补 3：果仔支付（彩虹易支付 V1 · MD5）—— 收银台链接签名 / 异步通知验签 / 金额校验 / 幂等 / 查单回跳 / 主动对账
async function phase4d(ctx, startPhase) {
  section('18c) 果仔支付（易支付 V1 MD5）：收银台跳转 + 异步通知 + 查单补单');
  const http = require('http');
  const EKEY = 'e2e-epay-key-0123456789abcdef';
  const EPID = '1004';
  const mockPaid = {};   // out_trade_no -> { paid:bool, money, trade_no }
  const mockPort = await freePort();
  const mockSrv = http.createServer((req, res) => {
    const u = new URL(req.url, `http://127.0.0.1:${mockPort}`);
    if (u.pathname === '/api.php' && u.searchParams.get('act') === 'order') {
      const no = u.searchParams.get('out_trade_no') || '';
      const pid = u.searchParams.get('pid') || '';
      const key = u.searchParams.get('key') || '';
      let body;
      if (pid !== EPID) body = { code: -2, msg: '商户不存在' };
      else if (key !== EKEY) body = { code: -3, msg: '商户密钥错误' };
      else if (!mockPaid[no]) body = { code: -1, msg: '订单号不存在' };
      else {
        const m = mockPaid[no];
        body = {
          code: 1, msg: '查询订单号成功！', trade_no: m.trade_no, out_trade_no: no,
          type: 'alipay', pid: EPID, name: 'KunClient 订阅', money: m.money,
          status: m.paid ? 1 : 0, addtime: '2026-12-29 20:00:00',
        };
      }
      res.writeHead(200, { 'Content-Type': 'application/json' });
      return res.end(JSON.stringify(body));
    }
    res.writeHead(404); res.end('not found');
  });
  await new Promise((r) => mockSrv.listen(mockPort, '127.0.0.1', r));
  try {
    await startPhase({
      PAYMENT_SANDBOX: '0', PAYMENT_AFDIAN_ENABLED: '0',
      PAYMENT_EPAY_ENABLED: '1', PAYMENT_EPAY_BASE_URL: `http://127.0.0.1:${mockPort}`,
      PAYMENT_EPAY_PID: EPID, PAYMENT_EPAY_KEY: EKEY,
    });

    const epaySignOf = (params) => {
      const keys = Object.keys(params)
        .filter((k) => k !== 'sign' && k !== 'sign_type' && params[k] !== undefined && params[k] !== null && String(params[k]) !== '')
        .sort();
      return crypto.createHash('md5').update(keys.map((k) => `${k}=${params[k]}`).join('&') + EKEY, 'utf8').digest('hex');
    };

    // 1) 套餐接口与统计暴露 epay
    let r = await api('/api/v2/subscription/plans');
    check('epay：plans.meta.paymentMethods.epay=true', !!(r.json && r.json.meta && r.json.meta.paymentMethods && r.json.meta.paymentMethods.epay), JSON.stringify(r.json && r.json.meta));
    eq('epay：meta.epayChannels', r.json && r.json.meta && r.json.meta.epayChannels, ['alipay', 'wxpay']);
    r = await api('/api/v2/admin/subscription/stats', { token: ctx.adminToken });
    check('epay：统计 paymentMethods.epay=true', !!(r.json && r.json.data && r.json.data.paymentMethods && r.json.data.paymentMethods.epay), JSON.stringify(r.json && r.json.data && r.json.data.paymentMethods));

    // 2) 未指定 provider 默认落到 epay；订单金额服务端计算
    const tokenE = await register('epaybuyer_' + SUFFIX);
    r = await api('/api/subscription/orders', { method: 'POST', token: tokenE, body: { planCode: 'monthly' } });
    check('epay：默认下单成功', r.status === 200 && r.json && r.json.success, `${r.status} ${r.text.slice(0, 200)}`);
    const ord1 = r.json.data;
    eq('epay：默认 provider=epay', ord1.provider, 'epay');
    eq('epay：月度订单金额 2800 分', ord1.amountCents, 2800);
    check('epay：返回 payUrl', /\/pay\/[0-9a-f]+$/.test(ord1.payUrl || ''), String(ord1.payUrl));
    const payToken1 = String(ord1.payUrl).split('/').pop();

    // 3) 支付页：两个渠道按钮，签名/金额/商户号/回调地址正确
    r = await api('/pay/' + payToken1);
    eq('epay：支付页 200', r.status, 200);
    const links = [...r.text.matchAll(/href="([^"]*submit\.php[^"]*)"/g)].map((m) => m[1].replace(/&amp;/g, '&'));
    eq('epay：支付页含支付宝+微信两个按钮', links.length, 2);
    let linkOk = links.length === 2;
    for (const link of links) {
      const u = new URL(link);
      const q = Object.fromEntries(u.searchParams.entries());
      if (u.pathname !== '/submit.php') linkOk = false;
      if (q.pid !== EPID || q.out_trade_no !== ord1.orderNo || q.money !== '28.00') linkOk = false;
      if (!/\/api\/v2\/payment\/epay\/notify$/.test(q.notify_url || '')) linkOk = false;
      if (!/\/pay\/epay\/return$/.test(q.return_url || '')) linkOk = false;
      if (q.sign_type !== 'MD5' || q.sign !== epaySignOf(q)) linkOk = false;
    }
    check('epay：submit.php 链接参数+MD5 签名全部正确', linkOk, links.join(' | ').slice(0, 300));
    check('epay：支付页含微信/支付宝渠道文案', /支付宝支付/.test(r.text) && /微信支付/.test(r.text), '');
    check('epay：支付页会轮询支付状态', r.text.includes('/status') && r.text.includes("status === 'paid'"), '');

    // 4) 状态接口 pending
    r = await api('/api/v2/pay/' + payToken1 + '/status');
    eq('epay：状态接口 pending', r.json && r.json.data && r.json.data.status, 'pending');

    const notifyBase = (over = {}) => {
      const p = {
        pid: EPID, trade_no: 'EP' + SUFFIX + '01', out_trade_no: ord1.orderNo, type: 'alipay',
        name: 'KunClient 订阅', money: '28.00', trade_status: 'TRADE_SUCCESS', ...over,
      };
      p.sign = epaySignOf(p);
      p.sign_type = 'MD5';
      return p;
    };

    // 5) 签名错 / 金额错 → fail，订单不动
    let bad = notifyBase(); bad.sign = '0'.repeat(32);
    r = await api('/api/v2/payment/epay/notify?' + new URLSearchParams(bad).toString());
    eq('epay：伪造签名通知回 fail', r.text.trim(), 'fail');
    let wrongMoney = notifyBase({ money: '0.01' });
    r = await api('/api/v2/payment/epay/notify?' + new URLSearchParams(wrongMoney).toString());
    eq('epay：金额不符通知回 fail', r.text.trim(), 'fail');
    let notSuccess = notifyBase({ trade_status: 'WAIT_BUYER_PAY' });
    r = await api('/api/v2/payment/epay/notify?' + new URLSearchParams(notSuccess).toString());
    eq('epay：非成功状态通知回 fail', r.text.trim(), 'fail');
    r = await api('/api/subscription/orders/' + ord1.id, { token: tokenE });
    eq('epay：坏通知后订单仍 pending', r.json && r.json.data && r.json.data.status, 'pending');
    eq('epay：坏通知后未开通', (await me(tokenE)).licensed, false);

    // 6) 正确通知（GET）→ success，订单 paid，订阅开通
    r = await api('/api/v2/payment/epay/notify?' + new URLSearchParams(notifyBase()).toString());
    eq('epay：正确通知回 success', r.text.trim(), 'success');
    r = await api('/api/subscription/orders/' + ord1.id, { token: tokenE });
    eq('epay：通知后订单 paid', r.json && r.json.data && r.json.data.status, 'paid');
    eq('epay：通知后 provider=epay', r.json && r.json.data && r.json.data.provider, 'epay');
    const meAfterPaid = await me(tokenE);
    eq('epay：通知后 licensed=true', meAfterPaid.licensed, true);
    const endAfterPaid = meAfterPaid.subscription && meAfterPaid.subscription.periodEnd;

    // 7) 重复通知幂等（POST 形式）→ success，不重复加时长
    r = await api('/api/v2/payment/epay/notify', { method: 'POST', body: notifyBase() });
    eq('epay：重复通知(POST)回 success', r.text.trim(), 'success');
    const meAfterDup = await me(tokenE);
    eq('epay：重复通知不重复加时长', meAfterDup.subscription && meAfterDup.subscription.periodEnd, endAfterPaid);
    r = await api('/api/v2/pay/' + payToken1 + '/status');
    eq('epay：状态接口 paid', r.json && r.json.data && r.json.data.status, 'paid');

    // 8) 没收到异步通知时：同步回跳页主动查单补入账
    r = await api('/api/subscription/orders', { method: 'POST', token: tokenE, body: { planCode: 'yearly', provider: 'epay' } });
    const ord2 = r.json && r.json.data;
    check('epay：年度订单创建', !!ord2 && ord2.provider === 'epay' && ord2.amountCents === 12800, r.text.slice(0, 200));
    mockPaid[ord2.orderNo] = { paid: true, money: '128.00', trade_no: 'EPQ' + SUFFIX + '02' };
    r = await api('/pay/epay/return?out_trade_no=' + encodeURIComponent(ord2.orderNo));
    eq('epay：回跳页 200', r.status, 200);
    check('epay：回跳页显示支付成功', /支付成功/.test(r.text), r.text.slice(0, 120));
    r = await api('/api/subscription/orders/' + ord2.id, { token: tokenE });
    eq('epay：回跳查单后订单 paid', r.json && r.json.data && r.json.data.status, 'paid');
    const me2 = await me(tokenE);
    check('epay：回跳补单后有效期叠加（> 原到期日）', me2.subscription && new Date(me2.subscription.periodEnd).getTime() > new Date(endAfterPaid).getTime(), `${endAfterPaid} -> ${me2.subscription && me2.subscription.periodEnd}`);

    // 9) 查单金额不符时不入账（防 0.01 元白嫖）
    r = await api('/api/subscription/orders', { method: 'POST', token: tokenE, body: { planCode: 'monthly', provider: 'epay' } });
    const ord3 = r.json && r.json.data;
    mockPaid[ord3.orderNo] = { paid: true, money: '0.01', trade_no: 'EPQ' + SUFFIX + '03' };
    r = await api('/pay/epay/return?out_trade_no=' + encodeURIComponent(ord3.orderNo));
    check('epay：查单金额不符不入账（显示确认中）', /确认中/.test(r.text), r.text.slice(0, 160));
    r = await api('/api/subscription/orders/' + ord3.id, { token: tokenE });
    eq('epay：金额不符订单仍 pending', r.json && r.json.data && r.json.data.status, 'pending');

    // 10) 无此订单的通知 → fail
    r = await api('/api/v2/payment/epay/notify?' + new URLSearchParams(notifyBase({ out_trade_no: 'NO-SUCH-ORDER' })).toString());
    eq('epay：未知订单通知回 fail', r.text.trim(), 'fail');
  } finally {
    await new Promise((r) => mockSrv.close(r));
  }
}

// ═══════════════════════════════════════════════════════════════════════
// 阶段五：强制加密模式（发布新版客户端后才可切）
// ═══════════════════════════════════════════════════════════════════════
async function phase5(ctx) {
  section('19) 强制加密模式（enforce）');
  let r = await api('/api/v2/subscription/me', { headers: await signedHeaders('GET', '/api/v2/subscription/me', ctx.tokenA, '') });
  eq('enforce：明文 v2 → 426', r.status, 426);
  eq('enforce：错误码 ENC_REQUIRED', r.json && r.json.code, 'ENC_REQUIRED');

  const er = await encryptedRequest('GET', '/api/v2/subscription/me', ctx.tokenA, '');
  r = await api('/api/v2/subscription/me', { headers: er.headers });
  check('enforce：加密请求 → 200 信封', r.status === 200 && r.json && r.json.enc === 'A256GCM',
    `status=${r.status} body=${r.text.slice(0, 160)}`);
  let dec = null;
  try { dec = JSON.parse(encOpen(er.keys.s2c, r.json).toString('utf8')); } catch { dec = null; }
  eq('enforce：解密后 licensed=true', dec && dec.data && dec.data.licensed, true);

  // 控制台/官网走 v1 重写，不在加密强制范围内（否则浏览器页面直接死掉）。
  r = await api('/api/subscription/me', { token: ctx.tokenA });
  check('enforce：v1 控制台路径仍明文可用', r.status === 200 && r.json && r.json.success === true && !r.json.enc);

  r = await api('/api/subscription/plans');
  check('enforce：公开套餐接口仍明文', r.status === 200 && r.json && !r.json.enc && Array.isArray(r.json.data));
}

// ═══════════════════════════════════════════════════════════════════════
// 主流程
// ═══════════════════════════════════════════════════════════════════════
(async () => {
  const port = await freePort();
  BASE = `http://127.0.0.1:${port}`;
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'kunsub-test-'));
  const dbPath = path.join(tmpDir, 'test.sqlite');
  let server = null;
  let ctx = null;
  let legacy = null;
  console.log('订阅系统服务端 E2E：DB=' + dbPath + ' PORT=' + port);

  const startPhase = async (extraEnv) => {
    // 同一端口重启：必须先停旧进程，否则新进程 EADDRINUSE，请求仍打到旧配置。
    if (server) {
      try { await server.stop(); } catch { /* 忽略 */ }
      server = null;
    }
    server = new TestServer(dbPath, extraEnv);
    await server.start(port);
  };
  const stopPhase = async () => {
    if (server) await server.stop();
    server = null;
  };

  try {
    // 阶段一
    await startPhase({});
    ctx = await phase1();
    await stopPhase();

    // 停机改库：插入旧 VIP 账号 + 把 userC 的订阅改成已过期
    legacy = await prebuildLegacy(dbPath, { expired: { userId: ctx.idC } });

    // 阶段二（正常支付开关；验证启动迁移 + 到期）
    await startPhase({});
    await phase2(ctx, legacy);
    await stopPhase();

    // 阶段三（沙箱关闭）
    await startPhase({ PAYMENT_SANDBOX: '0' });
    await phase3(ctx);
    await stopPhase();

    // 阶段四（爱发电真实支付通道：沙箱关闭 + afdian 开启）
    await startPhase({ PAYMENT_SANDBOX: '0', PAYMENT_AFDIAN_ENABLED: '1', PAYMENT_AFDIAN_CAMPAIGN_ID: 'ks_e2e_camp' });
    await phase4(ctx, startPhase);
    await stopPhase();

    // 阶段四·补（爱发电兑换码订单 / 自动补发兑换码）
    await phase4b(ctx, startPhase);
    await stopPhase();
    await phase4c(ctx, startPhase);
    await stopPhase();
    // 阶段四·补 3（果仔支付 / 易支付 V1 MD5）
    await phase4d(ctx, startPhase);
    await stopPhase();

    // 阶段五（强制加密：验证灰度开关本身，不用于当前线上）
    await startPhase({
      PAYMENT_SANDBOX: '0',
      PAYMENT_AFDIAN_ENABLED: '1',
      PAYMENT_AFDIAN_CAMPAIGN_ID: 'ks_e2e_camp',
      API_ENC_MODE: 'enforce',
    });
    await phase5(ctx);
    await stopPhase();

    // 迁移幂等：重启两次后 legacy 订阅仍只有一条
    const SQL = await initSqlJs();
    const dbCheck = new SQL.Database(fs.readFileSync(dbPath));
    const res = dbCheck.exec("SELECT COUNT(*) FROM subscriptions WHERE source = 'legacy'");
    dbCheck.close();
    const legacyCount = res.length ? res[0].values[0][0] : -1;
    section('15) 迁移幂等');
    eq('重启后 legacy 订阅不重复插入', legacyCount, 1);
  } catch (e) {
    failCount++;
    failures.push('测试中断: ' + e.message);
    console.error('\n\x1b[31m测试中断\x1b[0m: ' + (e.stack || e.message));
    if (server) console.error('\n--- server 最近输出 ---\n' + server.output());
  } finally {
    try { await stopPhase(); } catch (e) { console.error('清理 server 失败: ' + e.message); }
    try { fs.rmSync(tmpDir, { recursive: true, force: true }); } catch { /* 忽略 */ }
  }

  console.log('\n════════════════════════════════════════');
  console.log(`结果：\x1b[32m${passCount} PASS\x1b[0m / ${failCount ? '\x1b[31m' : ''}${failCount} FAIL\x1b[0m`);
  if (failCount) {
    console.log('\n失败项：');
    failures.forEach((f) => console.log('  · ' + f));
  }
  console.log('════════════════════════════════════════');
  // 阶段四起的支付链路新增后，事件循环在 stdout flush 前可能残留 handle，强制以退出码退出，避免挂起。
  process.exit(failCount ? 1 : 0);
})().catch((e) => {
  console.error('FATAL:', e && e.stack ? e.stack : e);
  process.exitCode = 1;
});