/**
 * 统一软配置（软口）
 * 优先级：环境变量 > server/config.local.json > server/config.json > 内置中性默认值
 *
 * - 人为修改：编辑同目录 config.json（公共默认值）；机器/环境私有值放 config.local.json
 *   （可选，优先级更高，用于本地覆盖，建议不入库）。模板见 config.example.json。
 * - 临时覆盖/运维：使用环境变量（PORT、JWT_SECRET、PUBLIC_URL、DB_PATH、ADMIN_USER、
 *   ADMIN_PASS、ADMIN_EMAIL、MAIL_HOST、MAIL_PORT、MAIL_SECURE、MAIL_USER、MAIL_PASS、
 *   MAIL_FROM、MAIL_DISABLE、MAIL_AUTH_TYPE、MAIL_OAUTH_CLIENT_ID、MAIL_OAUTH_CLIENT_SECRET、
 *   MAIL_OAUTH_REFRESH_TOKEN、JWT_SECRET_FILE、SUBSCRIPTION_ENABLED、SUBSCRIPTION_ENFORCED、
 *   SUBSCRIPTION_TRIAL_DAYS、SUBSCRIPTION_TRIAL_ENABLED、PAYMENT_SANDBOX）。
 * - 两个配置文件不存在或字段缺失时回退内置默认值，保证服务始终可启动。
 * - 敏感项不再硬编码在代码中：jwt_secret 为空时自动生成并持久化到 .runtime/jwt.secret；
 *   admin.password 为空时跳过管理员账号播种/同步。
 */
const fs = require('fs');
const path = require('path');
const crypto = require('crypto');

const ROOT = __dirname;
const BASE_CONFIG_FILE = path.join(ROOT, 'config.json');
const LOCAL_CONFIG_FILE = path.join(ROOT, 'config.local.json');
const SECRET_FILE = process.env.JWT_SECRET_FILE || path.join(ROOT, '.runtime', 'jwt.secret');

const DEFAULTS = {
  port: 3000,
  jwt_secret: '',
  public_url: '',
  db_path: '',
  admin: { username: 'admin', password: '', sync: false },
  developer: { username: '', password: '', sync: false },
  admin_email: '',
  mail: {
    enabled: false,
    host: 'smtp.qq.com',
    port: 465,
    secure: true,
    user: '',
    pass: '',
    from: '',
    // 认证方式：'password'（基础认证，QQ 邮箱/自建 SMTP）；'oauth2'（现代认证，Outlook.com / Microsoft 365 必需）
    authType: 'password',
    // 发送通道：'smtp'（默认，走 host/port 的 SMTP）；'graph'（Microsoft Graph /me/sendMail ——
    // 个人 Outlook.com 的 SMTP/IMAP 若被微软账号层面拒绝（535 5.7.3 / authenticated but not connected），
    // Graph 是官方推荐路径，不受 IMAP/SMTP 协议开关影响，只需 mail.oauth2 的 refreshToken 带 Graph Mail.Send 权限）
    mode: 'smtp',
    // authType='oauth2' 时使用。accessToken 可留空，nodemailer 会用 refreshToken 自动换取。
    oauth2: { clientId: '', clientSecret: '', refreshToken: '', accessToken: '' }
  },
  // ====== 订阅系统（2026-12-18 恢复订阅制）=======
  // 账号登录仍然必填；订阅到期后客户端锁定**设备与刷机功能**，
  // 登录/浏览/日志/更新/设置等非设备功能不受影响。
  // subscription_enforced=0 是紧急回滚开关（DB app_settings 优先）。
  subscription: {
    enabled: true,
    enforced: true,
    trial_days: 7,
    trial_enabled: false,
    plans: [
      { code: 'monthly', name: '月度订阅', price_cents: 2800, duration_days: 30, badge: '', sort: 10 },
      { code: 'yearly', name: '年度订阅', price_cents: 12800, duration_days: 365, badge: '', sort: 20 }
    ]
  },
  // ====== 支付（2026-11）=======
  // sandbox=true 时只有沙箱确认按钮可用（NODE_ENV=production 会被强制禁用）。
  // 真实商户号/证书只放 config.local.json（已 gitignore），本文件不写任何密钥。
  payment: {
    // 生产环境必须 false —— 沙箱支付等于「点一下免费开通」。
    sandbox: false,
    currency: 'CNY',
    order_ttl_minutes: 15,
    wechat: { enabled: false, appId: '', mchId: '', notifyUrl: '' },
    alipay: { enabled: false, appId: '', notifyUrl: '' },
    // 果仔支付（彩虹易支付 V1 · MD5）：支付宝/微信收银台 + 异步通知 + 主动查单对账。
    // 商户后台：https://pay.lnnwxhn.cn/  → API 信息里的 商户ID / MD5 商户密钥 填到 config.local.json。
    epay: {
      enabled: false,
      baseUrl: 'https://pay.lnnwxhn.cn',
      pid: '',
      key: '',
      channels: ['alipay', 'wxpay'],
      notifyUrl: '', // 留空 = {publicUrl}/api/v2/payment/epay/notify
      returnUrl: ''  // 留空 = {publicUrl}/pay/epay/return
    },
    // 爱发电：产品页直接付款 + webhook 自动到账（备注用户名可自动认人，
    // 没写备注的在客户端凭订单号认领，见 subscription.js afdian_* 表）。
    afdian: {
      enabled: true,
      campaignId: '9c65d9cc617011ed81c352540025c377',
      campaignUrl: 'https://afdian.com/item/15c370d8fad111f19c4a525400c8052f',
      // 各套餐对应的爱发电商品页（官网 / 控制台按套餐分别跳转）。
      planUrls: {
        monthly: 'https://afdian.com/item/15c370d8fad111f19c4a525400c8052f',
        yearly: 'https://afdian.com/item/f0747b86db6011f1be6b52540025c377'
      },
      notifyUrl: '',
      webhookPublicKey: '',
      // Webhook 共享密钥：爱发电后台填 https://kunawa.cn/api/v2/afdian/webhook?token=<这个值>。
      // 没配 RSA 公钥时它是唯一能挡住伪造推送的东西，生产必须设。
      webhookSecret: '',
      // 爱发电开放 API（2026-12-29）：自动开通失败时，把自动生成的兑换码**私信**发给买家。
      // 在爱发电开发者后台（/dashboard/dev）拿 API Token，连同你的爱发电 user_id 填这里；
      // 不填也能用：兑换码会生成并显示在控制台「待认领」里，可复制发买家 / 买家可凭订单号认领。
      apiUserId: '',
      apiToken: '',
      apiBase: '' // 留空默认 https://afdian.com（环境变量 PAYMENT_AFDIAN_API_BASE 可覆盖，测试用假服务）
    }
  },
  // ====== API 报文体加密（2026-11）=======
  // mode:
  //   off      不启用（握手不宣告能力，客户端保持明文）
  //   optional 兼容灰度（默认）：带 X-Enc 头才加解密，旧客户端仍可明文访问
  //   enforce  强制：所有非公开 v2 业务接口必须加密，旧客户端会被 426 拦截
  // 🔴 新客户端发布前不要切 enforce —— 已发行的 2.4.x 客户端不会加密。
  enc: {
    mode: 'optional'
  }
};

/** 读取 JSON 配置文件；optional=true 时解析失败仅告警 */
function readJson(file, optional) {
  try {
    if (!fs.existsSync(file)) return {};
    return JSON.parse(fs.readFileSync(file, 'utf8')) || {};
  } catch (e) {
    if (optional) console.warn(`[配置] ${path.basename(file)} 解析失败，已忽略: ${e.message}`);
    else console.error(`[配置] ${path.basename(file)} 解析失败，已忽略并使用默认配置: ${e.message}`);
    return {};
  }
}

/** jwt_secret 缺失时：复用已持久化密钥，否则自动生成并落盘（保证重启后登录态仍有效） */
function ensureJwtSecret(secret) {
  if (secret) return secret;
  try {
    if (fs.existsSync(SECRET_FILE)) {
      const saved = String(fs.readFileSync(SECRET_FILE, 'utf8')).trim();
      if (saved) return saved;
    }
    const generated = crypto.randomBytes(32).toString('hex');
    fs.mkdirSync(path.dirname(SECRET_FILE), { recursive: true });
    fs.writeFileSync(SECRET_FILE, generated, { mode: 0o600 });
    console.warn(`[配置] 未配置 jwt_secret，已自动生成并写入 ${SECRET_FILE}（可用 JWT_SECRET 环境变量或 config.json 覆盖）`);
    return generated;
  } catch (e) {
    console.warn(`[配置] 未配置 jwt_secret 且自动落盘失败(${e.message})，本次运行使用临时密钥（重启后登录态失效）`);
    return crypto.randomBytes(32).toString('hex');
  }
}

function load() {
  const file = readJson(BASE_CONFIG_FILE, false);
  const local = readJson(LOCAL_CONFIG_FILE, true);
  const env = process.env;
  const c = { ...DEFAULTS, ...file, ...local };
  c.admin = { ...DEFAULTS.admin, ...(file.admin || {}), ...(local.admin || {}) };
  c.developer = { ...DEFAULTS.developer, ...(file.developer || {}), ...(local.developer || {}) };
  c.mail = { ...DEFAULTS.mail, ...(file.mail || {}), ...(local.mail || {}) };
  // oauth2 是嵌套对象，需单独深合并（浅合并会被 local 的整体覆盖掉）
  c.mail.oauth2 = {
    ...DEFAULTS.mail.oauth2,
    ...((file.mail && file.mail.oauth2) || {}),
    ...((local.mail && local.mail.oauth2) || {})
  };
  // 订阅 / 支付同样是嵌套配置：浅合并会把 local 整个 plans 数组覆盖掉（这没问题），
  // 但 payment.wechat / alipay 需要单独深合并，否则只写一个字段就会把其余默认值清空。
  c.subscription = {
    ...DEFAULTS.subscription,
    ...(file.subscription || {}),
    ...(local.subscription || {})
  };
  if (!Array.isArray(c.subscription.plans) || !c.subscription.plans.length) {
    c.subscription.plans = DEFAULTS.subscription.plans;
  }
  c.payment = {
    ...DEFAULTS.payment,
    ...(file.payment || {}),
    ...(local.payment || {})
  };
  c.payment.wechat = {
    ...DEFAULTS.payment.wechat,
    ...((file.payment && file.payment.wechat) || {}),
    ...((local.payment && local.payment.wechat) || {})
  };
  c.payment.alipay = {
    ...DEFAULTS.payment.alipay,
    ...((file.payment && file.payment.alipay) || {}),
    ...((local.payment && local.payment.alipay) || {})
  };
  c.payment.epay = {
    ...DEFAULTS.payment.epay,
    ...((file.payment && file.payment.epay) || {}),
    ...((local.payment && local.payment.epay) || {})
  };
  c.payment.afdian = {
    ...DEFAULTS.payment.afdian,
    ...((file.payment && file.payment.afdian) || {}),
    ...((local.payment && local.payment.afdian) || {})
  };
  c.enc = {
    ...DEFAULTS.enc,
    ...(file.enc || {}),
    ...(local.enc || {})
  };
  c.enc.mode = String(c.enc.mode || 'optional').toLowerCase();
  if (!['off', 'optional', 'enforce'].includes(c.enc.mode)) c.enc.mode = 'optional';

  if (env.PORT) c.port = Number(env.PORT) || c.port;
  if (env.JWT_SECRET) c.jwt_secret = env.JWT_SECRET;
  if (env.PUBLIC_URL) c.public_url = env.PUBLIC_URL;
  if (env.DB_PATH) c.db_path = env.DB_PATH;
  if (env.ADMIN_USER) c.admin.username = env.ADMIN_USER;
  if (env.ADMIN_PASS) c.admin.password = env.ADMIN_PASS;
  // 显式传空串 = 关闭开发者在启动时播种/校正（测试用；普通运行时不要传）。
  if (env.DEVELOPER_USER !== undefined) c.developer.username = env.DEVELOPER_USER;
  if (env.DEVELOPER_PASS !== undefined) c.developer.password = env.DEVELOPER_PASS;
  if (env.ADMIN_EMAIL) c.admin_email = env.ADMIN_EMAIL;
  if (env.MAIL_HOST) c.mail.host = env.MAIL_HOST;
  if (env.MAIL_PORT) c.mail.port = Number(env.MAIL_PORT) || c.mail.port;
  if (env.MAIL_SECURE) c.mail.secure = !(env.MAIL_SECURE === '0' || env.MAIL_SECURE === 'false');
  if (env.MAIL_USER) c.mail.user = env.MAIL_USER;
  if (env.MAIL_PASS) c.mail.pass = env.MAIL_PASS;
  if (env.MAIL_FROM) c.mail.from = env.MAIL_FROM;
  if (env.MAIL_AUTH_TYPE) c.mail.authType = env.MAIL_AUTH_TYPE;
  if (env.MAIL_OAUTH_CLIENT_ID) c.mail.oauth2.clientId = env.MAIL_OAUTH_CLIENT_ID;
  if (env.MAIL_OAUTH_CLIENT_SECRET) c.mail.oauth2.clientSecret = env.MAIL_OAUTH_CLIENT_SECRET;
  if (env.MAIL_OAUTH_REFRESH_TOKEN) c.mail.oauth2.refreshToken = env.MAIL_OAUTH_REFRESH_TOKEN;
  if (env.MAIL_DISABLE === '1' || env.MAIL_DISABLE === 'true') c.mail.enabled = false;
  // 订阅 / 支付的环境变量覆盖：给本地联调与端到端测试用（生产改 config.json / 控制台设置）。
  if (env.SUBSCRIPTION_ENABLED) c.subscription.enabled = env.SUBSCRIPTION_ENABLED !== '0' && env.SUBSCRIPTION_ENABLED !== 'false';
  if (env.SUBSCRIPTION_ENFORCED) c.subscription.enforced = env.SUBSCRIPTION_ENFORCED !== '0' && env.SUBSCRIPTION_ENFORCED !== 'false';
  if (env.SUBSCRIPTION_TRIAL_DAYS) c.subscription.trial_days = Number(env.SUBSCRIPTION_TRIAL_DAYS) || 0;
  if (env.SUBSCRIPTION_TRIAL_ENABLED) c.subscription.trial_enabled = env.SUBSCRIPTION_TRIAL_ENABLED !== '0' && env.SUBSCRIPTION_TRIAL_ENABLED !== 'false';
  if (env.PAYMENT_SANDBOX) c.payment.sandbox = env.PAYMENT_SANDBOX !== '0' && env.PAYMENT_SANDBOX !== 'false';
  // 爱发电（Afdian）众筹支付通道：enabled=true 后用户可下单 provider=afdian；
  // campaignId / campaignUrl 用于生成「前往爱发电项目页」的支付链接。
  if (env.PAYMENT_AFDIAN_ENABLED) c.payment.afdian.enabled = env.PAYMENT_AFDIAN_ENABLED !== '0' && env.PAYMENT_AFDIAN_ENABLED !== 'false';
  if (env.PAYMENT_AFDIAN_CAMPAIGN_ID) c.payment.afdian.campaignId = String(env.PAYMENT_AFDIAN_CAMPAIGN_ID);
  if (env.PAYMENT_AFDIAN_CAMPAIGN_URL) c.payment.afdian.campaignUrl = String(env.PAYMENT_AFDIAN_CAMPAIGN_URL);
  if (env.PAYMENT_AFDIAN_WEBHOOK_PUBLIC_KEY) c.payment.afdian.webhookPublicKey = String(env.PAYMENT_AFDIAN_WEBHOOK_PUBLIC_KEY);
  if (env.PAYMENT_AFDIAN_WEBHOOK_SECRET) c.payment.afdian.webhookSecret = String(env.PAYMENT_AFDIAN_WEBHOOK_SECRET);
  // 果仔支付（彩虹易支付 V1 · MD5）
  if (env.PAYMENT_EPAY_ENABLED) c.payment.epay.enabled = env.PAYMENT_EPAY_ENABLED !== '0' && env.PAYMENT_EPAY_ENABLED !== 'false';
  if (env.PAYMENT_EPAY_BASE_URL) c.payment.epay.baseUrl = String(env.PAYMENT_EPAY_BASE_URL);
  if (env.PAYMENT_EPAY_PID) c.payment.epay.pid = String(env.PAYMENT_EPAY_PID);
  if (env.PAYMENT_EPAY_KEY) c.payment.epay.key = String(env.PAYMENT_EPAY_KEY);
  // API 报文体加密模式（off / optional / enforce）；测试与灰度切换用。
  if (env.API_ENC_MODE) c.enc.mode = String(env.API_ENC_MODE).toLowerCase();
  if (!['off', 'optional', 'enforce'].includes(c.enc.mode)) c.enc.mode = 'optional';

  c.port = Number(c.port) || DEFAULTS.port;
  c.jwt_secret = ensureJwtSecret(String(c.jwt_secret || '').trim());
  c.publicUrl = String(c.public_url || '').replace(/\/+$/, '') || `http://localhost:${c.port}`;
  c.dbFile = c.db_path ? path.resolve(ROOT, c.db_path) : path.join(ROOT, 'database.sqlite');

  if (c.mail.enabled) {
    const mailAuthType = String(c.mail.authType || 'password').toLowerCase();
    if (mailAuthType === 'oauth2') {
      if (!c.mail.user || !c.mail.oauth2.clientId || !c.mail.oauth2.refreshToken) {
        console.warn('[配置] mail.authType=oauth2 但 mail.user / oauth2.clientId / oauth2.refreshToken 未齐全，发信会失败');
      }
    } else if (!c.mail.user || !c.mail.pass) {
      console.warn('[配置] mail.enabled=true 但 mail.user / mail.pass 未配置，发信会失败；如需关闭请设 mail.enabled=false 或环境变量 MAIL_DISABLE=1');
    }
  }
  if (!String(c.admin.password || '').trim()) {
    console.warn('[配置] admin.password 未配置（config.json → admin.password 或环境变量 ADMIN_PASS），将跳过管理员账号播种/同步');
  }
  return c;
}

module.exports = load();
