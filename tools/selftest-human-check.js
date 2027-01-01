/**
 * 官网人机检测自测（无副作用）
 *
 * A 部分：lib/humanCheck.js 状态机单元测试（假时钟 + 固定随机源 + PNG 结构校验）。
 * B 部分：把 server.js 复制到临时目录（连同 lib/humanCheck.js），起真实 HTTP 服务，
 *         验证「官网通道必须过人机验证、原生签名客户端不受影响」。
 *
 * 用法：cd tools && node selftest-human-check.js
 * 依赖：express / sql.js 等（与 server.js 相同）。按顺序探测：
 *   ① 环境变量 KUN_SELFTEST_DEPS 指向的 node_modules
 *   ② _archive/server/node_modules
 *   ③ tmp/captcha-deps/node_modules（本地开发临时安装目录）
 * 都没有时脚本会给出 npm ci 指引并退出。
 *
 * 调试钩子：子进程带 KUN_HUMAN_DEBUG=1 时，取题接口额外返回 debugAnswer
 * （仅存在于临时拷贝里，真实 server.js / lib 不含该逻辑）。
 */
const fs = require('fs');
const os = require('os');
const path = require('path');
const crypto = require('crypto');
const zlib = require('zlib');
const { spawn } = require('child_process');

const ROOT = path.join(__dirname, '..');
const SERVER_DIR = (() => {
  for (const rel of ['server', path.join('_archive', 'server')]) {
    const d = path.join(ROOT, rel);
    if (fs.existsSync(path.join(d, 'server.js'))) return d;
  }
  console.error('找不到 server 目录');
  process.exit(2);
})();

function depsDir() {
  const candidates = [
    process.env.KUN_SELFTEST_DEPS,
    path.join(SERVER_DIR, 'node_modules'),
    path.join(ROOT, 'tmp', 'captcha-deps', 'node_modules'),
  ].filter(Boolean);
  for (const d of candidates) {
    if (fs.existsSync(path.join(d, 'express')) && fs.existsSync(path.join(d, 'sql.js'))) return d;
  }
  console.error('缺少服务端依赖（express / sql.js）。任选其一：');
  console.error('  · cd ' + SERVER_DIR + ' && npm ci');
  console.error('  · cd ' + path.join(ROOT, 'tmp', 'captcha-deps') + ' && npm ci');
  console.error('  · 设置 KUN_SELFTEST_DEPS 指向含依赖的 node_modules');
  process.exit(2);
}

let pass = 0, fail = 0;
const failures = [];
function ok(name, cond, extra = '') {
  if (cond) { pass++; console.log('  [PASS] ' + name); }
  else { fail++; failures.push(name + (extra ? ' -> ' + extra : '')); console.log('  [FAIL] ' + name + (extra ? '  -> ' + extra : '')); }
}

/* ════════════════════ A. 状态机单元测试 ════════════════════ */

function crc32(buf) {
  let c = ~0;
  for (let i = 0; i < buf.length; i++) {
    c ^= buf[i];
    for (let k = 0; k < 8; k++) c = (c & 1) ? (0xedb88320 ^ (c >>> 1)) : (c >>> 1);
  }
  return ~c >>> 0;
}

function unitTests() {
  console.log('\n[A] lib/humanCheck.js 单元测试');
  const hc = require(path.join(SERVER_DIR, 'lib', 'humanCheck'));

  // 固定随机源 + 假时钟
  let byte = 0;
  const fakeRandom = (n) => {
    const b = Buffer.alloc(n);
    for (let i = 0; i < n; i++) b[i] = (byte++) & 0xff;
    return b;
  };
  let clock = 1_000_000;
  const m = new hc.HumanCheck({ now: () => clock, randomBytes: fakeRandom });

  // 题目：一次性 / 答案归一化 / 时效
  const c1 = m.issue('1.1.1.1', 'login');
  ok('取题返回 id + data URI', /^[0-9a-f]{36}$/.test(c1.id) && c1.image.startsWith('data:image/png;base64,'));
  ok('题目 3 分钟时效', c1.expiresIn === 180, String(c1.expiresIn));

  // c1 的答案未知（随机源是我们给的，但没有导出明文）——
  // 再开一个实例并用 render 桩捕获答案，逐项验证状态机。
  let lastAnswer = '';
  const m2 = new hc.HumanCheck({
    now: () => clock,
    randomBytes: fakeRandom,
    render: (answer) => { lastAnswer = answer; return 'data:image/png;base64,' + Buffer.from('stub-' + answer).toString('base64'); },
  });
  const q = m2.issue('1.1.1.1', 'login');
  ok('render 桩拿到 5 位答案', /^[A-HJ-NP-Z2-9]{5}$/.test(lastAnswer), lastAnswer);
  ok('小写作答也通过（NFKC + 大写归一）', m2.verifyCaptcha({ ip: '1.1.1.1', purpose: 'login', id: q.id, answer: lastAnswer.toLowerCase() }).ok);
  ok('一题只用一次（第二次验证失效）', m2.verifyCaptcha({ ip: '1.1.1.1', purpose: 'login', id: q.id, answer: lastAnswer }).reason === 'invalid');

  const q2 = m2.issue('1.1.1.1', 'login');
  ok('答错返回 wrong', m2.verifyCaptcha({ ip: '1.1.1.1', purpose: 'login', id: q2.id, answer: 'ZZZZZ' }).reason === 'wrong');
  ok('答错同样作废题目', m2.verifyCaptcha({ ip: '1.1.1.1', purpose: 'login', id: q2.id, answer: lastAnswer }).reason === 'invalid');

  const q3 = m2.issue('1.1.1.1', 'login');
  ok('IP 不匹配不放行（不消费）', m2.verifyCaptcha({ ip: '2.2.2.2', purpose: 'login', id: q3.id, answer: lastAnswer }).reason === 'invalid');
  ok('用途不匹配不放行（不消费）', m2.verifyCaptcha({ ip: '1.1.1.1', purpose: 'register', id: q3.id, answer: lastAnswer }).reason === 'invalid');
  ok('原 IP / 原用途仍可用', m2.verifyCaptcha({ ip: '1.1.1.1', purpose: 'login', id: q3.id, answer: lastAnswer }).ok);

  const q4 = m2.issue('1.1.1.1', 'login');
  clock += 4 * 60 * 1000;
  ok('过期题目拒绝', m2.verifyCaptcha({ ip: '1.1.1.1', purpose: 'login', id: q4.id, answer: lastAnswer }).reason === 'expired');
  clock = 1_000_000;

  // 票据
  const t1 = m2.issueTicket('3.3.3.3', 'login');
  ok('票据签发', typeof t1.token === 'string' && t1.token.length > 20);
  const tCheck = m2.check({ ip: '3.3.3.3', purpose: 'login', humanTicket: t1.token });
  ok('check() 走票据通道', tCheck.ok && tCheck.method === 'ticket');
  ok('票据一次性', m2.check({ ip: '3.3.3.3', purpose: 'login', humanTicket: t1.token }).ok === false);
  const t2 = m2.issueTicket('3.3.3.3', 'register');
  ok('票据用途绑定', m2.check({ ip: '3.3.3.3', purpose: 'login', humanTicket: t2.token }).ok === false);
  ok('票据 IP 绑定', m2.check({ ip: '4.4.4.4', purpose: 'register', humanTicket: t2.token }).ok === false);
  const t3 = m2.issueTicket('3.3.3.3', 'reset');
  clock += 11 * 60 * 1000;
  ok('票据过期', m2.check({ ip: '3.3.3.3', purpose: 'reset', humanTicket: t3.token }).reason === 'expired');
  clock = 1_000_000;
  ok('check() 无凭据返回 missing', m2.check({ ip: '3.3.3.3', purpose: 'login' }).reason === 'missing');

  // PNG 结构：签名 / IHDR 尺寸 / IDAT 可解压 / 每块 CRC 正确
  const png = Buffer.from(hc.renderCaptcha('A2B3C').split(',')[1], 'base64');
  ok('PNG 签名', png.subarray(0, 8).equals(Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])));
  let off = 8, ihdr = null, idat = [], crcOk = true;
  while (off + 8 <= png.length) {
    const len = png.readUInt32BE(off);
    const type = png.toString('ascii', off + 4, off + 8);
    const data = png.subarray(off + 8, off + 8 + len);
    if (crc32(png.subarray(off + 4, off + 8 + len)) !== png.readUInt32BE(off + 8 + len)) crcOk = false;
    if (type === 'IHDR') ihdr = data;
    if (type === 'IDAT') idat.push(data);
    off += 12 + len;
  }
  ok('PNG 块 CRC 全部正确', crcOk);
  ok('IHDR 尺寸 168×56 · 8bit RGB', ihdr && ihdr.readUInt32BE(0) === 168 && ihdr.readUInt32BE(4) === 56 && ihdr[8] === 8 && ihdr[9] === 2);
  const raw = zlib.inflateSync(Buffer.concat(idat));
  ok('像素数据长度正确', raw.length === 56 * (1 + 168 * 3), String(raw.length));
  ok('非法答案被拒绝', (() => { try { hc.renderCaptcha('00O1I'); return false; } catch { return true; } })());
  ok('0/O/1/I 不在字符表', !/[01OI]/.test(hc.ALPHABET));
}

/* ════════════════════ B. 服务端集成测试 ════════════════════ */

const PORT = 3137;
const BASE = `http://127.0.0.1:${PORT}`;
const TMP_DIR = fs.mkdtempSync(path.join(os.tmpdir(), 'kunhuman-'));

async function api(p, method = 'GET', body = null, headers = {}) {
  const r = await fetch(BASE + p, {
    method,
    headers: body ? Object.assign({ 'Content-Type': 'application/json' }, headers) : headers,
    body: body ? JSON.stringify(body) : undefined,
  });
  const text = await r.text();
  let json; try { json = JSON.parse(text); } catch { json = { raw: text }; }
  return { status: r.status, json };
}

async function signedApi(p, body) {
  const hs = await api('/api/v2/client/handshake', 'POST', {});
  const { sid, secret } = hs.json.data;
  const ts = Date.now().toString();
  const nonce = crypto.randomBytes(8).toString('hex');
  const bodyStr = JSON.stringify(body || {});
  const bodyHash = crypto.createHash('sha256').update(bodyStr).digest('hex');
  const sig = crypto.createHmac('sha256', secret)
    .update(ts + '\n' + nonce + '\nPOST\n' + p + '\n' + bodyHash)
    .digest('base64');
  return api(p, 'POST', body, {
    'x-sig-sid': sid, 'x-sig-ts': ts, 'x-sig-nonce': nonce, 'x-sig': sig,
  });
}

async function freshCaptcha(purpose) {
  const r = await api('/api/auth/captcha?purpose=' + purpose);
  return r.json.data; // { id, image, expiresIn, purpose, debugAnswer }
}

function prepare() {
  const DEPS = depsDir();
  const dir = path.join(TMP_DIR, 'srv');
  fs.mkdirSync(path.join(dir, 'lib'), { recursive: true });
  let src = fs.readFileSync(path.join(SERVER_DIR, 'server.js'), 'utf8');
  const subs = [
    ["const cfg = require('./config');", `const cfg = require('./config');
cfg.port = ${PORT};
cfg.jwt_secret = 'humantest_jwt_secret';
cfg.dbFile = ${JSON.stringify(path.join(TMP_DIR, 'test.sqlite'))};
cfg.publicUrl = 'http://127.0.0.1:${PORT}';
cfg.mail.enabled = false;
cfg.admin = { username: 'admin', password: 'selftest_admin_pass', sync: false };`],
    ["seedSetting('feedback_notify', '1');", "seedSetting('feedback_notify', '0');"],
    ["data: { id: c.id, image: c.image, expiresIn: c.expiresIn, purpose }",
     "data: { id: c.id, image: c.image, expiresIn: c.expiresIn, purpose, debugAnswer: c.debugAnswer }"],
  ];
  for (const [from, to] of subs) {
    if (!src.includes(from)) throw new Error('注入失败：未找到标记 ' + JSON.stringify(from.slice(0, 60)) + '（server.js 结构可能已变化）');
    src = src.replace(from, to);
  }
  fs.writeFileSync(path.join(dir, 'server.js'), src);
  fs.writeFileSync(path.join(dir, 'lib', 'humanCheck.js'), fs.readFileSync(path.join(SERVER_DIR, 'lib', 'humanCheck.js')).toString('utf8')
    .replace(`    this.challenges.set(id, rec);
    const image = this.render(answer);
    return { id, image, expiresIn: Math.max(1, Math.round(this.ttlMs / 1000)) };`,
     `    this.challenges.set(id, rec);
    if (process.env.KUN_HUMAN_DEBUG) rec.debugAnswer = answer;
    const image = this.render(answer);
    return { id, image, expiresIn: Math.max(1, Math.round(this.ttlMs / 1000)), debugAnswer: rec.debugAnswer };`));
  for (const f of ['config.js', 'subscription.js']) {
    fs.copyFileSync(path.join(SERVER_DIR, f), path.join(dir, f));
  }
  try { fs.symlinkSync(DEPS, path.join(dir, 'node_modules'), 'junction'); } catch { /* 退回 NODE_PATH */ }
  return { dir, DEPS };
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function integrationTests() {
  console.log('\n[B] 服务端集成测试（临时目录 + 临时数据库，端口 ' + PORT + '）');
  const { dir, DEPS } = prepare();
  const child = spawn(process.execPath, [path.join(dir, 'server.js')], {
    cwd: dir,
    env: Object.assign({}, process.env, { KUN_HUMAN_DEBUG: '1', NODE_PATH: DEPS }),
    // 受限沙箱里 spawn 带管道会 EPERM（DSH 文件沙箱边界）：服务端日志改用
    // 健康检查轮询 + 各断言的响应体输出兜底，这里直接 ignore。
    stdio: 'ignore',
  });
  let exited = null;
  child.on('exit', (code, sig) => { exited = code ?? sig; });

  try {
    let up = false;
    for (let i = 0; i < 40; i++) {
      try { const r = await api('/api/health'); if (r.json && r.json.status === 'ok') { up = true; break; } } catch { }
      await sleep(400);
    }
    if (!up) throw new Error('服务器未就绪 (exit=' + exited + ')');
    console.log('  ✓ 服务器已就绪');

    // 1) 取题接口
    const cap = await freshCaptcha('login');
    ok('取题接口返回 id / image / debugAnswer', !!(cap && cap.id && String(cap.image).startsWith('data:image/png') && /^[A-HJ-NP-Z2-9]{5}$/.test(cap.debugAnswer || '')), JSON.stringify(cap).slice(0, 120));

    // 2) 先注册一个用户（走 v1 注册通道 = 官网通道，需要人机验证）
    const rc = await freshCaptcha('register');
    let r = await api('/api/register', 'POST', {
      username: 'humantest_a', password: 'pass123456',
      captchaId: rc.id, captchaAnswer: rc.debugAnswer, agree: true, crossBorderConsent: true,
    });
    ok('官网注册（带人机验证）成功', r.status === 200 && r.json.success && !!r.json.data?.token, JSON.stringify(r.json).slice(0, 160));

    // 3) 登录必须带人机验证
    r = await api('/api/login', 'POST', { username: 'humantest_a', password: 'pass123456', app: 'console' });
    ok('无凭据登录被拒 CAPTCHA_REQUIRED', r.status === 400 && r.json.code === 'CAPTCHA_REQUIRED', JSON.stringify(r.json).slice(0, 120));

    const wc = await freshCaptcha('login');
    r = await api('/api/login', 'POST', { username: 'humantest_a', password: 'pass123456', app: 'console', captchaId: wc.id, captchaAnswer: 'ZZZZZ' });
    ok('答错被拒 CAPTCHA_WRONG', r.status === 400 && r.json.code === 'CAPTCHA_WRONG', JSON.stringify(r.json).slice(0, 120));

    r = await api('/api/login', 'POST', { username: 'humantest_a', password: 'pass123456', app: 'console', captchaId: wc.id, captchaAnswer: wc.debugAnswer });
    ok('同一题答错后不可复用', r.status === 400 && r.json.code === 'CAPTCHA_EXPIRED', JSON.stringify(r.json).slice(0, 120));

    const gc = await freshCaptcha('login');
    r = await api('/api/login', 'POST', { username: 'humantest_a', password: 'pass123456', app: 'console', captchaId: gc.id, captchaAnswer: gc.debugAnswer });
    ok('答对登录成功', r.status === 200 && r.json.success && !!r.json.data?.token, JSON.stringify(r.json).slice(0, 160));

    const sc = await freshCaptcha('login');
    r = await api('/api/login', 'POST', { username: 'humantest_a', password: 'pass123456', app: 'console', captchaId: sc.id, captchaAnswer: sc.debugAnswer });
    ok('同一题首次使用成功', r.status === 200 && r.json.success, JSON.stringify(r.json).slice(0, 120));
    r = await api('/api/login', 'POST', { username: 'humantest_a', password: 'pass123456', app: 'console', captchaId: sc.id, captchaAnswer: sc.debugAnswer });
    ok('同一题二次使用被拒（一次性）', r.status === 400 && r.json.code === 'CAPTCHA_EXPIRED', JSON.stringify(r.json).slice(0, 120));

    const xc = await freshCaptcha('login');
    r = await api('/api/login', 'POST', { username: 'humantest_a', password: 'pass123456', app: 'console', captchaId: xc.id, captchaAnswer: xc.debugAnswer, humanTicket: 'bogus-ticket' });
    ok('无效票据不干扰有效图题', r.status === 200 && r.json.success, JSON.stringify(r.json).slice(0, 120));

    // 4) 原生客户端（v2 签名，不带 app:'console'）不受闸门影响
    r = await signedApi('/api/v2/login', { username: 'humantest_a', password: 'pass123456' });
    ok('原生签名登录免人机验证', r.status === 200 && r.json.success && !!r.json.data?.token, JSON.stringify(r.json).slice(0, 160));

    // 5) 原生客户端但声明 app:'console' → 仍按官网通道处理
    r = await signedApi('/api/v2/login', { username: 'humantest_a', password: 'pass123456', app: 'console' });
    ok('v2 + app:console 同样被闸门拦截', r.status === 400 && r.json.code === 'CAPTCHA_REQUIRED', JSON.stringify(r.json).slice(0, 120));

    // 6) 发验证码：官网通道需要人机验证；邮件未启用时同样先过闸门。
    //    （type=login/reset 会先查「该邮箱未注册」，这里用 type=register + 未注册邮箱直达邮件检查）
    const bc = await freshCaptcha('register');
    r = await api('/api/auth/send-code', 'POST', { email: 'newguy@example.invalid', type: 'register' });
    ok('发码无凭据被拒', r.status === 400 && r.json.code === 'CAPTCHA_REQUIRED', JSON.stringify(r.json).slice(0, 120));
    r = await api('/api/auth/send-code', 'POST', { email: 'newguy@example.invalid', type: 'register', captchaId: bc.id, captchaAnswer: bc.debugAnswer });
    ok('邮件未启用 → 503（但人机闸门已放行）', r.status === 503, JSON.stringify(r.json).slice(0, 120));
    r = await api('/api/auth/send-code', 'POST', { email: 'newguy@example.invalid', type: 'register', captchaId: bc.id, captchaAnswer: bc.debugAnswer });
    ok('闸门一次性（同一题不复活）', r.status === 400 && r.json.code === 'CAPTCHA_EXPIRED', JSON.stringify(r.json).slice(0, 120));

    // 7) 原生客户端发码不受闸门影响（直达邮件检查 → 503）
    r = await signedApi('/api/v2/auth/send-code', { email: 'newguy@example.invalid', type: 'register' });
    ok('原生签名发码免人机验证', r.status === 503 && String(r.json.message || '').includes('邮件服务未启用'), JSON.stringify(r.json).slice(0, 120));

    // 8) 找回密码（v1）也需要人机验证
    r = await api('/api/auth/reset-password', 'POST', { email: 'x@example.invalid', code: '000000', newPassword: 'newpass123' });
    ok('找回密码无凭据被拒', r.status === 400 && r.json.code === 'CAPTCHA_REQUIRED', JSON.stringify(r.json).slice(0, 120));

    // 9) 邮箱验证码登录同样被拦
    r = await api('/api/auth/code-login', 'POST', { email: 'humantest_a@example.invalid', code: '000000' });
    ok('邮箱验证码登录无凭据被拒', r.status === 400 && r.json.code === 'CAPTCHA_REQUIRED', JSON.stringify(r.json).slice(0, 120));

    // 10) 邮箱验证码注册同样被拦
    r = await api('/api/auth/code-register', 'POST', {
      username: 'humantest_b', password: 'pass123456', email: 'b@example.invalid', code: '000000',
      agree: true, legalVersion: 8, crossBorderConsent: true,
    });
    ok('邮箱验证码注册无凭据被拒', r.status === 400 && r.json.code === 'CAPTCHA_REQUIRED', JSON.stringify(r.json).slice(0, 120));
  } finally {
    try { child.kill(); } catch { }
    await sleep(300);
    try { fs.rmSync(TMP_DIR, { recursive: true, force: true }); } catch { }
  }
}

(async () => {
  console.log('[自测] 官网人机检测（humanCheck）');
  try { unitTests(); } catch (e) { fail++; failures.push('单元测试异常: ' + e.message); console.log('  [FAIL] 单元测试异常: ' + e.message); }
  try { await integrationTests(); } catch (e) { fail++; failures.push('集成测试异常: ' + e.message); console.log('  [FAIL] 集成测试异常: ' + (e.stack || e.message)); }

  console.log(`\n===== 自测结果: ${pass} 通过, ${fail} 失败 =====`);
  if (failures.length) {
    console.log('失败项:');
    failures.forEach((f) => console.log('  · ' + f));
    process.exit(1);
  }
})();
