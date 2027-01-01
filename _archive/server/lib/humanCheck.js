'use strict';

/**
 * 官网人机检测（自托管，无第三方依赖）。
 *
 * 设计目标：
 *   · 注册 / 登录 / 找回密码在真正处理请求之前先过一道人机验证；
 *   · 验证码是一张 5 位字符的位图（PNG），答案只留在服务端，响应里不出现明文；
 *   · 每题一次性、短时效，并绑定 IP 与用途（login / register / reset）；
 *   · 邮件验证码发送成功后签发一张短时「已验证票据」，让同一次人机验证可以
 *     顺利用于接下来的登录 / 注册 / 重置，不用连续看两张图；
 *   · 全部状态只存在进程内存：重启即清空，用户重新验证即可，不污染数据库。
 *
 * 这不是替代 WAF / 设备风控的银弹，而是给官网账号入口增加一道真实的人机门槛，
 * 并与现有的 IP 限流、邮箱频控、登录失败限流叠加。
 */

const crypto = require('crypto');
const zlib = require('zlib');

const ALPHABET = 'ABCDEFGHJKLMNPQRSTUVWXYZ23456789';   // 去掉 0/O/1/I 等易混字符
const ANSWER_LENGTH = 5;
const CHALLENGE_TTL_MS = 3 * 60 * 1000;
const TICKET_TTL_MS = 10 * 60 * 1000;
const MAX_CHALLENGES = 20000;
const MAX_TICKETS = 20000;
const PURPOSES = ['login', 'register', 'reset'];

/* ───────────────────────────── 5×7 点阵字形 ───────────────────────────── */

const GLYPHS = {
  A: ['01110', '10001', '10001', '11111', '10001', '10001', '10001'],
  B: ['11110', '10001', '10001', '11110', '10001', '10001', '11110'],
  C: ['01111', '10000', '10000', '10000', '10000', '10000', '01111'],
  D: ['11110', '10001', '10001', '10001', '10001', '10001', '11110'],
  E: ['11111', '10000', '10000', '11110', '10000', '10000', '11111'],
  F: ['11111', '10000', '10000', '11110', '10000', '10000', '10000'],
  G: ['01111', '10000', '10000', '10011', '10001', '10001', '01111'],
  H: ['10001', '10001', '10001', '11111', '10001', '10001', '10001'],
  J: ['00111', '00010', '00010', '00010', '10010', '10010', '01100'],
  K: ['10001', '10010', '10100', '11000', '10100', '10010', '10001'],
  L: ['10000', '10000', '10000', '10000', '10000', '10000', '11111'],
  M: ['10001', '11011', '10101', '10101', '10001', '10001', '10001'],
  N: ['10001', '11001', '10101', '10011', '10001', '10001', '10001'],
  P: ['11110', '10001', '10001', '11110', '10000', '10000', '10000'],
  Q: ['01110', '10001', '10001', '10001', '10101', '10010', '01101'],
  R: ['11110', '10001', '10001', '11110', '10100', '10010', '10001'],
  S: ['01111', '10000', '10000', '01110', '00001', '00001', '11110'],
  T: ['11111', '00100', '00100', '00100', '00100', '00100', '00100'],
  U: ['10001', '10001', '10001', '10001', '10001', '10001', '01110'],
  V: ['10001', '10001', '10001', '10001', '10001', '01010', '00100'],
  W: ['10001', '10001', '10001', '10101', '10101', '10101', '01010'],
  X: ['10001', '10001', '01010', '00100', '01010', '10001', '10001'],
  Y: ['10001', '10001', '01010', '00100', '00100', '00100', '00100'],
  Z: ['11111', '00001', '00010', '00100', '01000', '10000', '11111'],
  '2': ['01110', '10001', '00001', '00010', '00100', '01000', '11111'],
  '3': ['11110', '00001', '00001', '01110', '00001', '00001', '11110'],
  '4': ['00010', '00110', '01010', '10010', '11111', '00010', '00010'],
  '5': ['11111', '10000', '11110', '00001', '00001', '10001', '01110'],
  '6': ['00110', '01000', '10000', '11110', '10001', '10001', '01110'],
  '7': ['11111', '00001', '00010', '00100', '01000', '01000', '01000'],
  '8': ['01110', '10001', '10001', '01110', '10001', '10001', '01110'],
  '9': ['01110', '10001', '10001', '01111', '00001', '00010', '01100'],
};

/* ───────────────────────────── 随机数辅助 ───────────────────────────── */

function randomInt(n, randomBytes) {
  const limit = Math.floor(256 / n) * n;
  for (;;) {
    const v = randomBytes(1)[0];
    if (v < limit) return v % n;
  }
}

function randomFloat(randomBytes) {
  // 24 位精度足够做视觉抖动，也避免依赖 Math.random 的可预测序列。
  return randomBytes(3).readUIntBE(0, 3) / 0x1000000;
}

function generateAnswer(randomBytes = crypto.randomBytes) {
  let out = '';
  for (let i = 0; i < ANSWER_LENGTH; i++) out += ALPHABET[randomInt(ALPHABET.length, randomBytes)];
  return out;
}

function normalizeAnswer(value) {
  return String(value == null ? '' : value)
    .normalize('NFKC')
    .replace(/\s+/g, '')
    .toUpperCase();
}

function digestAnswer(answer) {
  return crypto.createHash('sha256').update('kun-human-v1\n' + answer, 'utf8').digest();
}

function safeEqual(a, b) {
  return a.length === b.length && crypto.timingSafeEqual(a, b);
}

/* ───────────────────────────── 位图渲染 ───────────────────────────── */

const IMG_W = 168;
const IMG_H = 56;
const INK = [
  [36, 23, 19],     // 墨
  [150, 36, 27],    // 朱红
  [46, 107, 94],    // 松绿
  [92, 69, 59],     // 褐
  [138, 90, 23],    // 古金
];
const NOISE = [
  [201, 168, 137],
  [185, 51, 39],
  [46, 107, 94],
  [166, 124, 61],
];

function createSurface() {
  return { w: IMG_W, h: IMG_H, pixels: new Float32Array(IMG_W * IMG_H * 3) };
}

function setPixel(surface, x, y, color, alpha) {
  x = Math.round(x);
  y = Math.round(y);
  if (x < 0 || y < 0 || x >= surface.w || y >= surface.h) return;
  const i = (y * surface.w + x) * 3;
  const a = Math.max(0, Math.min(1, alpha == null ? 1 : alpha));
  surface.pixels[i] = surface.pixels[i] * (1 - a) + color[0] * a;
  surface.pixels[i + 1] = surface.pixels[i + 1] * (1 - a) + color[1] * a;
  surface.pixels[i + 2] = surface.pixels[i + 2] * (1 - a) + color[2] * a;
}

function paintBackground(surface, rand) {
  const top = [255, 249, 241];
  const bottom = [247, 231, 215];
  const warm = [185, 51, 39];
  const cool = [46, 107, 94];
  for (let y = 0; y < surface.h; y++) {
    for (let x = 0; x < surface.w; x++) {
      const ty = y / (surface.h - 1);
      const tx = x / (surface.w - 1);
      const wave = 0.5 + 0.5 * Math.sin(tx * Math.PI * 2.2 + ty * 2.4 + rand() * 0.25);
      let r = top[0] * (1 - ty) + bottom[0] * ty;
      let g = top[1] * (1 - ty) + bottom[1] * ty;
      let b = top[2] * (1 - ty) + bottom[2] * ty;
      // 两个很淡的暖 / 冷色光斑，避免纯色底被简单阈值一刀切。
      const warmA = 0.035 * (1 - Math.abs(tx - 0.19 - ty * 0.2)) * (1 - ty * 0.5);
      const coolA = 0.028 * (1 - Math.abs(tx - 0.8 + ty * 0.16));
      r += (warm[0] - r) * warmA + (cool[0] - r) * coolA;
      g += (warm[1] - g) * warmA + (cool[1] - g) * coolA;
      b += (warm[2] - b) * warmA + (cool[2] - b) * coolA;
      // 极细的纸纹竖条
      const grain = Math.sin(x * 1.35 + wave * 2.2) * 1.1 + (rand() - 0.5) * 3.2;
      const idx = (y * surface.w + x) * 3;
      surface.pixels[idx] = r + grain;
      surface.pixels[idx + 1] = g + grain * 0.82;
      surface.pixels[idx + 2] = b + grain * 0.62;
    }
  }
}

function drawDisc(surface, cx, cy, radius, color, alpha) {
  const r = Math.max(0, radius);
  const x0 = Math.floor(cx - r - 1);
  const x1 = Math.ceil(cx + r + 1);
  const y0 = Math.floor(cy - r - 1);
  const y1 = Math.ceil(cy + r + 1);
  for (let y = y0; y <= y1; y++) {
    for (let x = x0; x <= x1; x++) {
      const dx = x + 0.5 - cx;
      const dy = y + 0.5 - cy;
      const d = Math.sqrt(dx * dx + dy * dy);
      // 边缘一像素抗锯齿
      const cover = Math.max(0, Math.min(1, r + 0.5 - d));
      if (cover > 0) setPixel(surface, x, y, color, alpha * cover);
    }
  }
}

function drawLine(surface, x0, y0, x1, y1, color, alpha, width) {
  const dx = x1 - x0;
  const dy = y1 - y0;
  const steps = Math.max(1, Math.ceil(Math.max(Math.abs(dx), Math.abs(dy)) * 1.5));
  const half = Math.max(0, (width || 1.2) - 0.5) / 2;
  for (let i = 0; i <= steps; i++) {
    const t = i / steps;
    const x = x0 + dx * t;
    const y = y0 + dy * t;
    if (half <= 0.1) {
      setPixel(surface, x, y, color, alpha);
    } else {
      drawDisc(surface, x + 0.5, y + 0.5, half, color, alpha);
    }
  }
}

function drawWave(surface, color, alpha, width, phase, amplitude, slope, freq) {
  const base = IMG_H * (0.28 + 0.44 * ((phase * 0.173) % 1));
  let prevX = 0;
  let prevY = base;
  for (let x = 0; x <= IMG_W; x += 2) {
    const t = x / IMG_W;
    const y = base
      + Math.sin(t * Math.PI * 2 * freq + phase) * amplitude
      + Math.sin(t * Math.PI * 4.3 * freq + phase * 1.7) * amplitude * 0.28
      + (t - 0.5) * slope;
    if (x > 0) drawLine(surface, prevX, prevY, x, y, color, alpha, width);
    prevX = x;
    prevY = y;
  }
}

/** 旋转的小方块：每组亮起的点阵像素画成一块，字符整体像被轻轻拧了一下。 */
function drawRotatedSquare(surface, cx, cy, size, angle, color, alpha) {
  const half = size / 2;
  const cos = Math.cos(angle);
  const sin = Math.sin(angle);
  const extent = Math.ceil(half * 1.42 + 1);
  const x0 = Math.floor(cx - extent);
  const x1 = Math.ceil(cx + extent);
  const y0 = Math.floor(cy - extent);
  const y1 = Math.ceil(cy + extent);
  for (let y = y0; y <= y1; y++) {
    for (let x = x0; x <= x1; x++) {
      const dx = x + 0.5 - cx;
      const dy = y + 0.5 - cy;
      const u = dx * cos + dy * sin;
      const v = -dx * sin + dy * cos;
      if (Math.abs(u) <= half && Math.abs(v) <= half) setPixel(surface, x, y, color, alpha);
    }
  }
}

function drawGlyph(surface, char, centerX, centerY, scale, angle, color, alpha) {
  const rows = GLYPHS[char];
  if (!rows) return;
  const cos = Math.cos(angle);
  const sin = Math.sin(angle);
  // size 略大于格子间距，让相邻方点互相咬合，避免断成孤立像素。
  const size = scale * 1.12;
  const gap = scale;
  for (let r = 0; r < 7; r++) {
    for (let c = 0; c < 5; c++) {
      if (rows[r][c] !== '1') continue;
      const lx = (c - 2) * gap;
      const ly = (r - 3) * gap;
      const px = centerX + lx * cos - ly * sin;
      const py = centerY + lx * sin + ly * cos;
      drawRotatedSquare(surface, px, py, size, angle, color, alpha);
    }
  }
}

function surfaceToPng(surface) {
  const w = surface.w;
  const h = surface.h;
  const stride = w * 3;
  const raw = Buffer.alloc((stride + 1) * h);
  for (let y = 0; y < h; y++) {
    raw[y * (stride + 1)] = 0;   // filter type 0 (None)
    for (let x = 0; x < stride; x++) {
      raw[y * (stride + 1) + 1 + x] = Math.max(0, Math.min(255, Math.round(surface.pixels[y * stride + x])));
    }
  }
  return encodePng(w, h, raw);
}

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = (c & 1) ? (0xedb88320 ^ (c >>> 1)) : (c >>> 1);
    table[n] = c >>> 0;
  }
  return table;
})();

function crc32(buffer) {
  let c = 0xffffffff;
  for (let i = 0; i < buffer.length; i++) c = CRC_TABLE[(c ^ buffer[i]) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

function pngChunk(type, data) {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length, 0);
  const head = Buffer.concat([Buffer.from(type, 'ascii'), data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(head), 0);
  return Buffer.concat([len, head, crc]);
}

function encodePng(width, height, rawScanlines) {
  const signature = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8;   // bit depth
  ihdr[9] = 2;   // color type: truecolor RGB
  ihdr[10] = 0;  // compression
  ihdr[11] = 0;  // filter
  ihdr[12] = 0;  // interlace
  const idat = zlib.deflateSync(rawScanlines, { level: 6 });
  return Buffer.concat([
    signature,
    pngChunk('IHDR', ihdr),
    pngChunk('IDAT', idat),
    pngChunk('IEND', Buffer.alloc(0)),
  ]);
}

/**
 * 把答案画成 PNG。返回可直接放进 <img src> 的 data URI；答案不会出现在返回值以外的地方。
 * @param {string} answer 由 generateAnswer() 产出的 5 位字符
 * @returns {string} data:image/png;base64,...
 */
function renderCaptcha(answer) {
  const chars = Array.from(String(answer || '').toUpperCase());
  if (!chars.length || chars.some((ch) => !GLYPHS[ch])) throw new Error('invalid captcha answer');
  const rb = crypto.randomBytes;
  const rand = () => randomFloat(rb);
  const surface = createSurface();
  paintBackground(surface, rand);

  // 背景：两条宽而淡的曲线 + 随机淡色纸屑，先铺在字下面。
  drawWave(surface, NOISE[0], 0.42, 2.4, rand() * 10 + 0.7, 8 + rand() * 5, (rand() - 0.5) * 12, 0.8 + rand() * 0.35);
  drawWave(surface, NOISE[3], 0.22, 1.7, rand() * 10 + 2.2, 7 + rand() * 5, (rand() - 0.5) * 14, 0.9 + rand() * 0.4);
  for (let i = 0; i < 70; i++) {
    const color = NOISE[randomInt(NOISE.length, rb)];
    drawDisc(surface, rand() * IMG_W, rand() * IMG_H, 0.45 + rand() * 1.25, color, 0.10 + rand() * 0.18);
  }

  // 字符：每个字独立随机倾斜 / 大小 / 基线，颜色在墨、朱、松绿等品牌色中轮换。
  const cell = 31.2;
  const startX = (IMG_W - cell * (chars.length - 1)) / 2;
  const inkOffset = randomInt(INK.length, rb);
  for (let i = 0; i < chars.length; i++) {
    const cx = startX + cell * i + (rand() - 0.5) * 4.4;
    const cy = IMG_H / 2 + (rand() - 0.5) * 8.5;
    const scale = 2.95 + rand() * 0.75;
    const angle = (rand() - 0.5) * 0.62;   // 约 ±17.8°
    const color = INK[(inkOffset + i) % INK.length];
    drawGlyph(surface, chars[i], cx, cy, scale, angle, color, 0.95);
  }

  // 前景干扰：两条较细的线从字上穿过，但透明度足够低，肉眼仍能辨认。
  drawWave(surface, NOISE[1], 0.24, 1.35, rand() * 10 + 4.1, 9 + rand() * 6, (rand() - 0.5) * 16, 1.05 + rand() * 0.4);
  drawWave(surface, NOISE[2], 0.18, 1.15, rand() * 10 + 6.3, 6 + rand() * 5, (rand() - 0.5) * 10, 1.2 + rand() * 0.3);
  for (let i = 0; i < 46; i++) {
    const color = NOISE[randomInt(NOISE.length, rb)];
    const x = rand() * IMG_W;
    const y = rand() * IMG_H;
    drawDisc(surface, x, y, 0.45 + rand() * 0.95, color, 0.10 + rand() * 0.16);
  }

  return 'data:image/png;base64,' + surfaceToPng(surface).toString('base64');
}

/* ───────────────────────────── 验证状态机 ───────────────────────────── */

function normalizePurpose(purpose) {
  const p = String(purpose || '').trim().toLowerCase();
  return PURPOSES.includes(p) ? p : '';
}

class HumanCheck {
  constructor(opts = {}) {
    this.ttlMs = Number(opts.ttlMs) > 0 ? Number(opts.ttlMs) : CHALLENGE_TTL_MS;
    this.ticketTtlMs = Number(opts.ticketTtlMs) > 0 ? Number(opts.ticketTtlMs) : TICKET_TTL_MS;
    this.maxChallenges = Number(opts.maxChallenges) > 0 ? Number(opts.maxChallenges) : MAX_CHALLENGES;
    this.maxTickets = Number(opts.maxTickets) > 0 ? Number(opts.maxTickets) : MAX_TICKETS;
    this.now = typeof opts.now === 'function' ? opts.now : Date.now;
    this.randomBytes = typeof opts.randomBytes === 'function' ? opts.randomBytes : crypto.randomBytes;
    this.render = typeof opts.render === 'function' ? opts.render : renderCaptcha;
    this.challenges = new Map();
    this.tickets = new Map();
  }

  _prune(now) {
    for (const [id, rec] of this.challenges) {
      if (rec.expiresAt <= now || rec.used) this.challenges.delete(id);
    }
    for (const [token, rec] of this.tickets) {
      if (rec.expiresAt <= now || rec.used) this.tickets.delete(token);
    }
  }

  _evictOldest(map, max) {
    while (map.size >= max) {
      const first = map.keys().next();
      if (first.done) break;
      map.delete(first.value);
    }
  }

  /** 颁发一道新题。同一 IP 大量取题由路由层限流，这里只保留容量上限。 */
  issue(ip, purpose) {
    const p = normalizePurpose(purpose);
    if (!p) throw new Error('invalid captcha purpose');
    const now = this.now();
    this._prune(now);
    this._evictOldest(this.challenges, this.maxChallenges);
    const id = this.randomBytes(18).toString('hex');
    const answer = generateAnswer(this.randomBytes);
    const rec = {
      id,
      answerDigest: digestAnswer(answer),
      purpose: p,
      ip: String(ip == null ? '' : ip),
      expiresAt: now + this.ttlMs,
      used: false,
    };
    this.challenges.set(id, rec);
    const image = this.render(answer);
    return { id, image, expiresIn: Math.max(1, Math.round(this.ttlMs / 1000)) };
  }

  /**
   * 校验并消费一道题。答错也会消费（一题只能试一次），必须重新取题。
   * @returns {{ok: boolean, reason?: string, method?: string}}
   */
  verifyCaptcha({ ip, purpose, id, answer }) {
    const now = this.now();
    const p = normalizePurpose(purpose);
    const cid = String(id == null ? '' : id).trim();
    if (!cid) return { ok: false, reason: 'missing' };
    const rec = this.challenges.get(cid);
    if (!rec) return { ok: false, reason: 'invalid' };
    if (rec.expiresAt <= now || rec.used) {
      this.challenges.delete(cid);
      return { ok: false, reason: 'expired' };
    }
    if (!p || rec.purpose !== p || rec.ip !== String(ip == null ? '' : ip)) {
      // 不消费：拿到题号但没有同等 IP/用途的人不能把真正用户的题作废。
      return { ok: false, reason: 'invalid' };
    }
    rec.used = true;
    this.challenges.delete(cid);
    const norm = normalizeAnswer(answer);
    if (!norm || norm.length > 32 || !safeEqual(rec.answerDigest, digestAnswer(norm))) {
      return { ok: false, reason: 'wrong' };
    }
    return { ok: true, reason: 'ok', method: 'captcha' };
  }

  /** 颁发短时票据：必须由已经通过人机验证的流程（发码成功）调用。 */
  issueTicket(ip, purpose) {
    const p = normalizePurpose(purpose);
    if (!p) throw new Error('invalid ticket purpose');
    const now = this.now();
    this._prune(now);
    this._evictOldest(this.tickets, this.maxTickets);
    const token = this.randomBytes(32).toString('base64url');
    this.tickets.set(token, {
      purpose: p,
      ip: String(ip == null ? '' : ip),
      expiresAt: now + this.ticketTtlMs,
      used: false,
    });
    return { token, expiresIn: Math.max(1, Math.round(this.ticketTtlMs / 1000)) };
  }

  consumeTicket({ ip, purpose, token }) {
    const now = this.now();
    const p = normalizePurpose(purpose);
    const t = String(token == null ? '' : token).trim();
    if (!t) return { ok: false, reason: 'missing' };
    const rec = this.tickets.get(t);
    if (!rec) return { ok: false, reason: 'invalid' };
    if (rec.expiresAt <= now || rec.used) {
      this.tickets.delete(t);
      return { ok: false, reason: 'expired' };
    }
    if (!p || rec.purpose !== p || rec.ip !== String(ip == null ? '' : ip)) {
      return { ok: false, reason: 'invalid' };
    }
    rec.used = true;
    this.tickets.delete(t);
    return { ok: true, reason: 'ok', method: 'ticket' };
  }

  /**
   * 统一入口：优先用票据，否则用图形验证码。两者都一次性。
   * @returns {{ok: boolean, reason?: string, method?: string}}
   */
  check({ ip, purpose, captchaId, captchaAnswer, humanTicket }) {
    const token = String(humanTicket == null ? '' : humanTicket).trim();
    let ticketResult = null;
    if (token) {
      ticketResult = this.consumeTicket({ ip, purpose, token });
      if (ticketResult.ok) return ticketResult;
    }
    if (captchaId) {
      return this.verifyCaptcha({ ip, purpose, id: captchaId, answer: captchaAnswer });
    }
    if (ticketResult) return ticketResult;
    return { ok: false, reason: 'missing' };
  }
}

module.exports = {
  ALPHABET,
  ANSWER_LENGTH,
  CHALLENGE_TTL_MS,
  TICKET_TTL_MS,
  PURPOSES,
  normalizeAnswer,
  normalizePurpose,
  generateAnswer,
  renderCaptcha,
  encodePng,
  HumanCheck,
};
