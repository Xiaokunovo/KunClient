#!/usr/bin/env node
/**
 * KunClient —— UI 改版意见征集邮件群发
 *
 * 给「所有绑定了邮箱且状态 active」的用户发一封界面改版意见征集信。
 *
 * 用法（在 /www/wwwroot/KunClient-server 下执行）：
 *   node send-ui-survey.js --dry-run                     # 只列收件人 + 验证认证 + 生成样例，不发信
 *   node send-ui-survey.js --send --to you@x.com         # 只发给自己（首次验证必做）
 *   node send-ui-survey.js --send                        # 真实群发（默认 800ms/封）
 *   node send-ui-survey.js --send --delay 1200           # 自定义单封间隔
 *   node send-ui-survey.js --send --resume               # 断点续发
 *
 * 本地预览（不在服务器上跑，只生成 HTML 看效果）：
 *   node send-ui-survey.js --preview out.html
 *
 * 设计要点：
 *  - 只读 database.sqlite（sql.js 读进内存，不写库、不改 server.js、不改配置）
 *  - 走 config.js 解析后的 mail 配置（与 server.js 同一条通道：阿里云 DirectMail + 基础认证）
 *  - HTML + 纯文本双正文（只有 HTML 是经典减分项，QQ 邮箱尤其明显）
 *  - 无图片、无追踪像素、只有 1 个 mailto 链接 —— 降低被判群发的概率
 *  - 必须带 Reply-To：mail.kunawa.cn 是「只发不收」域名（MX → mx01.dm.aliyun.com），
 *    不给 Reply-To 的话用户回信会全部 550 退信，征集等于白做。
 *  - 瞬时错误重试 3 次；550/地址不存在这类永久错误直接跳过，不白烧额度
 *  - 进度写 .send-progress.json，中断后 --resume 续发
 */
'use strict';

const fs = require('fs');
const os = require('os');
const path = require('path');

// ── 参数 ────────────────────────────────────────────────────────────────────
const args = process.argv.slice(2);
const DRY_RUN = args.includes('--dry-run');
const SEND = args.includes('--send');
const RESUME = args.includes('--resume');
const argOf = (name, dflt) => {
  const i = args.indexOf(name);
  return i >= 0 && args[i + 1] ? args[i + 1] : dflt;
};
const LIMIT = parseInt(argOf('--limit', '0'), 10) || 0;
const TO = argOf('--to', '');
const DELAY = Math.max(0, parseInt(argOf('--delay', '800'), 10) || 800);
const PREVIEW = argOf('--preview', '');

if (!DRY_RUN && !SEND && !PREVIEW) {
  console.error('用法: node send-ui-survey.js [--dry-run | --send | --preview <file>]');
  console.error('        [--limit N] [--to addr] [--delay ms] [--resume] [--reply-to addr]');
  process.exit(2);
}

// ── 配置（--preview 模式不需要在服务器上，允许缺依赖）──────────────────────
const ROOT = process.env.KUNCLIENT_BASE || __dirname;
let cfg = { mail: {}, admin_email: '', public_url: 'https://kunawa.cn' };
let nodemailer = null;
let initSqlJs = null;
try { cfg = require(path.join(ROOT, 'config.js')); } catch (_) { /* 本地预览可无 */ }
try { nodemailer = require(path.join(ROOT, 'node_modules', 'nodemailer')); } catch (_) { /* 同上 */ }
try { initSqlJs = require(path.join(ROOT, 'node_modules', 'sql.js')); } catch (_) { /* 同上 */ }

const MAIL = cfg.mail || {};
const FROM = process.env.MAIL_FROM || MAIL.from || 'KunClient <kunclient@mail.kunawa.cn>';
const SITE = cfg.public_url || 'https://kunawa.cn';
const PROGRESS = path.join(ROOT, '.send-progress.json');

// 回信地址：优先 --reply-to，其次管理员邮箱（线上是 2089449185@qq.com）。
// ⚠️ 这个值会同时用于 Reply-To 头和正文里的「直接回信」按钮，必须是真人能收信的地址。
const REPLY_TO = argOf('--reply-to', '') || process.env.SURVEY_REPLY_TO || cfg.admin_email || '';

// 社区渠道（写死：与客户端「关于」页的官方联系方式、服务器公告一致）
const QQ_GROUP = '1131208040';
const QQ_ID = '2089449185';

const SUBJECT = '【意见征集】KunClient 界面要大改了，想先听听你的意见';

// ── 品牌令牌（与 server.js 的 MAIL_BRAND 同色系）───────────────────────────
const B = {
  accent: '#7ab8f3', accentDeep: '#2f7fd0',
  accentWash: '#eef5fe', accentLine: '#a9cdf5',
  page: '#eef2f8', card: '#ffffff', ink: '#101828', ink2: '#4b5a71',
  ink3: '#8a97ab', line: '#e3e9f2', soft: '#f6f8fc',
};
const FONT = "-apple-system,BlinkMacSystemFont,'Segoe UI','PingFang SC','Microsoft YaHei',sans-serif";

const esc = (s) => String(s == null ? '' : s)
  .replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');

// ── 正文里的问题（开放式的四问）────────────────────────────────────────────
const QUESTIONS = [
  ['你用下来最顺手的，和最别扭的分别是哪个页面？',
   '比如 EDL 刷写、Fastboot、MTK、一键 Root、Payload 解包、设置——哪个你几乎天天开，哪个你打开就头疼。'],
  ['有没有哪个按钮、选项，你每次都找不到？',
   '「藏得太深」「名字看不懂」「点下去不知道会发生什么」都算。说得出具体哪一页最好。'],
  ['深色和浅色两套主题，看着舒服吗？',
   '字太小要眯眼、对比度不够、某个颜色刺眼、图标认不出来——任何一条都可以说。'],
  ['只能改一个地方的话，你最想改哪？',
   '优先级这件事我最想知道。你写下的第一条，大概率就是我会先动手的那一条。'],
];

// ── HTML ────────────────────────────────────────────────────────────────────
function buildHtml(username) {
  const name = String(username || '').trim();
  const hi = name ? `${esc(name)}，你好：` : '你好：';

  const qItems = QUESTIONS.map(([title, hint], i) =>
    `<tr><td style="padding:0 0 4px 0;font-size:14px;line-height:1.7;font-weight:600;color:${B.ink}">` +
      `<span style="color:${B.accentDeep};margin-right:6px">${i + 1}.</span>${esc(title)}</td></tr>` +
    `<tr><td style="padding:0 0 16px 20px;font-size:12.5px;line-height:1.8;color:${B.ink2}">${esc(hint)}</td></tr>`
  ).join('');

  const channel = (k, v) =>
    `<tr><td style="padding:0 0 3px 0;font-size:12.5px;line-height:1.75;color:${B.ink2}">` +
      `<span style="display:inline-block;min-width:64px;color:${B.ink3}">${k}</span>${v}</td></tr>`;

  const replyMail = esc(REPLY_TO || 'kunclient@mail.kunawa.cn');

  return `<!DOCTYPE html>
<html lang="zh-CN"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>${esc(SUBJECT)}</title></head>
<body style="margin:0;padding:0;background:${B.page};font-family:${FONT};">
<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0" style="background:${B.page};padding:28px 12px;">
<tr><td align="center">
<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0" style="max-width:600px;background:${B.card};border:1px solid ${B.line};border-radius:14px;overflow:hidden;">

  <tr><td style="height:4px;background:${B.accent};font-size:0;line-height:0">&nbsp;</td></tr>

  <tr><td style="padding:24px 30px 0 30px;">
    <div style="font-size:12px;letter-spacing:1.6px;color:${B.accentDeep};font-weight:600;">KUNCLIENT · 界面改版</div>
    <div style="font-size:21px;line-height:1.45;font-weight:700;color:${B.ink};margin-top:10px;">界面要做一次大改，想先听听你的意见</div>
    <div style="font-size:14px;line-height:1.9;color:${B.ink};margin-top:14px;">${hi}</div>
  </td></tr>

  <tr><td style="padding:10px 30px 0 30px;">
    <div style="font-size:14px;line-height:1.95;color:${B.ink2};">
      使用上的反馈我一直在收，但界面这件事，我觉得不该由我一个人拍板。
      手上的原型改了三轮，越改越拿不准——因为每天真正在用它刷机的不是我，是你。
    </div>
    <div style="font-size:14px;line-height:1.95;color:${B.ink2};margin-top:12px;">
      所以这次直接把问题摆出来问：<strong style="color:${B.ink}">下面四个问题，挑你有想法的答就行，一句话也算数，不用写得正式。</strong>
    </div>
  </td></tr>

  <tr><td style="padding:20px 30px 0 30px;">
    <table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0" style="background:${B.accentWash};border:1px solid ${B.accentLine};border-radius:12px;">
      <tr><td style="padding:18px 20px 4px 20px;">
        <table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0">${qItems}</table>
      </td></tr>
    </table>
  </td></tr>

  <tr><td style="padding:20px 30px 0 30px;">
    <div style="font-size:14px;line-height:1.95;color:${B.ink2};">
      写得越具体越有用。比如「导出刷机记录那个按钮太小，1080p 下老是点不中」
      就比「界面不好看」有用得多——前者我能直接改，后者我只能猜。
    </div>
  </td></tr>

  <tr><td style="padding:18px 30px 0 30px;">
    <div style="font-size:13px;font-weight:600;color:${B.ink};margin-bottom:8px;">三种回法，挑顺手的：</div>
    <table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0" style="background:${B.soft};border:1px solid ${B.line};border-radius:12px;">
      <tr><td style="padding:16px 18px;">
        <table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0">
          ${channel('① 客户端', '设置 → 诊断与日志 → 云端反馈 → <strong>问题反馈</strong>，类型选「功能建议」。'
              + '这条路会顺带带上版本号，最省事。<span style="color:' + B.ink3 + '">（需登录）</span>')}
          ${channel('② 回邮件', '直接回这封信，我手机和电脑都会看到。')}
          ${channel('③ QQ', '官方交流群 <strong>' + QQ_GROUP + '</strong>，或加我 <strong>' + QQ_ID + '</strong>。')}
        </table>
      </td></tr>
    </table>
  </td></tr>

  <tr><td style="padding:18px 30px 0 30px;">
    <table role="presentation" cellpadding="0" cellspacing="0" border="0"><tr>
      <td style="background:${B.accentDeep};border-radius:8px;">
        <a href="mailto:${replyMail}?subject=${encodeURIComponent('关于 KunClient 界面的建议')}"
           style="display:inline-block;padding:11px 22px;font-size:13.5px;font-weight:600;color:#ffffff;text-decoration:none;">直接回信给他</a>
      </td>
    </tr></table>
  </td></tr>

  <tr><td style="padding:22px 30px 0 30px;">
    <div style="font-size:14px;line-height:1.95;color:${B.ink2};">
      每一条我都会看。<strong style="color:${B.ink}">不会因为你提了意见就被告知「建议已收到」然后没下文</strong>——
      改了什么，下个版本的更新说明里会写出来。
    </div>
    <div style="font-size:14px;line-height:1.95;color:${B.ink2};margin-top:10px;">
      谢谢。
    </div>
    <div style="font-size:13px;color:${B.ink3};line-height:1.8;margin-top:6px;">— 小坤ovo</div>
  </td></tr>

  <tr><td style="padding:20px 30px 22px 30px;">
    <div style="border-top:1px solid ${B.line};padding-top:14px;font-size:11.5px;line-height:1.8;color:${B.ink3};">
      这封信只发这一次，不会反复打扰。你收到它，是因为这个邮箱绑定在你的 KunClient 账号上。<br>
      不想再收到这类征集，回复「退订」即可，我会把你从名单里去掉。<br>
      <a href="${esc(SITE)}" style="color:${B.ink3};">${esc(SITE)}</a>
    </div>
  </td></tr>

</table>
</td></tr></table>
</body></html>`;
}

// ── 纯文本（必须与 HTML 同内容，不能只是「请在浏览器中查看」）──────────────
function buildText(username) {
  const name = String(username || '').trim();
  const L = [];
  L.push(name ? `${name}，你好：` : '你好：');
  L.push('');
  L.push('界面要做一次大改，想先听听你的意见。');
  L.push('');
  L.push('使用上的反馈我一直在收，但界面这件事，我觉得不该由我一个人拍板。');
  L.push('手上的原型改了三轮，越改越拿不准——因为每天真正在用它刷机的不是我，是你。');
  L.push('');
  L.push('所以这次直接把问题摆出来问：下面四个问题，挑你有想法的答就行，一句话也算数。');
  L.push('');
  QUESTIONS.forEach(([title, hint], i) => {
    L.push(`  ${i + 1}. ${title}`);
    L.push(`     ${hint.replace(/\s+/g, ' ')}`);
    L.push('');
  });
  L.push('写得越具体越有用。比如「导出刷机记录那个按钮太小，1080p 下老是点不中」');
  L.push('就比「界面不好看」有用得多——前者我能直接改，后者我只能猜。');
  L.push('');
  L.push('三种回法，挑顺手的：');
  L.push(`  ① 客户端  设置 → 诊断与日志 → 云端反馈 → 「问题反馈」，类型选「功能建议」。（需登录）`);
  L.push(`  ② 回邮件  直接回这封信，我手机和电脑都会看到。`);
  L.push(`  ③ QQ      官方交流群 ${QQ_GROUP}，或加我 ${QQ_ID}。`);
  L.push('');
  L.push('每一条我都会看。不会因为你提了意见就被告知「建议已收到」然后没下文——');
  L.push('改了什么，下个版本的更新说明里会写出来。');
  L.push('');
  L.push('谢谢。');
  L.push('— 小坤ovo');
  L.push('');
  L.push('——');
  L.push('这封信只发这一次，不会反复打扰。你收到它，是因为这个邮箱绑定在你的 KunClient 账号上。');
  L.push('不想再收到这类征集，回复「退订」即可。');
  L.push(SITE);
  return L.join('\n');
}

// ── 收件人 ──────────────────────────────────────────────────────────────────
async function loadRecipients() {
  if (TO) return [{ username: '', email: TO }];
  if (!initSqlJs) throw new Error('sql.js 不可用，无法读 database.sqlite');
  const SQL = await initSqlJs();
  const dbPath = process.env.DB_PATH || cfg.db_path || path.join(ROOT, 'database.sqlite');
  const db = new SQL.Database(fs.readFileSync(dbPath));
  const res = db.exec(
    "select username, email from users where email is not null and email<>'' and status='active'"
  );
  if (!res.length) return [];
  return res[0].values.map((r) => ({ username: r[0] || '', email: String(r[1] || '').trim() }));
}

const loadProgress = () => {
  try { return JSON.parse(fs.readFileSync(PROGRESS, 'utf8')); } catch (_) { return { done: [] }; }
};
const saveProgress = (p) => {
  try { fs.writeFileSync(PROGRESS, JSON.stringify(p, null, 1)); } catch (_) { /* 忽略 */ }
};

// ── 主流程 ──────────────────────────────────────────────────────────────────
async function main() {
  // 本地预览：不需要数据库、不需要 SMTP
  if (PREVIEW) {
    const out = path.resolve(PREVIEW);
    fs.writeFileSync(out, buildHtml('小鸟'), 'utf8');
    console.log('预览已写入：' + out);
    console.log('预览用收件人名：小鸟（真实发送时换成各自的用户名）');
    return;
  }

  if (String(MAIL.authType || 'password').toLowerCase() !== 'password') {
    console.error('✗ 当前 mail.authType=' + MAIL.authType + '，本脚本只支持 password 认证。');
    process.exit(3);
  }
  if (!MAIL.enabled) {
    console.error('✗ mail.enabled=false，邮件通道未启用。');
    process.exit(3);
  }
  if (!REPLY_TO) {
    console.warn('⚠️ 没有可用的 Reply-To（--reply-to / SURVEY_REPLY_TO / config.admin_email 都为空）。');
    console.warn('   mail.kunawa.cn 不收信，用户回信会全部退信。');
  }

  const transporter = nodemailer.createTransport({
    host: MAIL.host,
    port: Number(MAIL.port),
    secure: !!MAIL.secure,
    auth: { user: MAIL.user, pass: MAIL.pass },
    pool: false,
    connectionTimeout: 20000,
    greetingTimeout: 20000,
    socketTimeout: 30000,
  });

  let list = await loadRecipients();

  // 邮箱去重（大小写不敏感）
  const seen = new Set();
  list = list.filter((r) => {
    const k = r.email.toLowerCase();
    if (!k || seen.has(k)) return false;
    seen.add(k);
    return true;
  });

  const progress = loadProgress();
  if (RESUME && progress.done && progress.done.length) {
    const done = new Set(progress.done.map((s) => String(s).toLowerCase()));
    const before = list.length;
    list = list.filter((r) => !done.has(r.email.toLowerCase()));
    console.log(`[resume] 跳过已成功 ${before - list.length} 个，剩 ${list.length} 个`);
  }
  if (LIMIT > 0) list = list.slice(0, LIMIT);

  console.log(`SMTP     : ${MAIL.host}:${MAIL.port} (secure=${!!MAIL.secure}, authType=${MAIL.authType})`);
  console.log(`From     : ${FROM}`);
  console.log(`Reply-To : ${REPLY_TO || '(未设置 —— 用户回信会退信！)'}`);
  console.log(`Subject  : ${SUBJECT}`);
  console.log(`收件人   : ${list.length} 个`);

  if (DRY_RUN) {
    console.log('\n[1/3] 验证 SMTP 认证（EHLO+AUTH+NOOP，不发送邮件）…');
    try {
      await transporter.verify();
      console.log('      ✓ verify() 通过');
    } catch (e) {
      console.log('      ✗ verify() 失败: ' + e.message);
      console.log('      → 认证不通，真实发送必然失败，已中止。');
      process.exit(4);
    }

    console.log('\n[2/3] 收件人清单（前 10 个，邮箱已打码）');
    list.slice(0, 10).forEach((r) => {
      const m = String(r.email).replace(/^(.{2}).*(@.*)$/, '$1***$2');
      console.log(`      ${m}${r.username ? '  (' + r.username + ')' : ''}`);
    });
    if (list.length > 10) console.log(`      … 其余 ${list.length - 10} 个`);

    console.log('\n[3/3] 生成样例');
    const out = path.join(os.tmpdir(), 'ui-survey-preview.html');
    fs.writeFileSync(out, buildHtml(list[0] ? list[0].username : ''), 'utf8');
    console.log(`      HTML: ${out}`);
    console.log(`      纯文本正文 ${buildText(list[0] ? list[0].username : '').length} 字符`);
    console.log(`\n预计用时：${list.length} 封 × ${DELAY}ms ≈ ${Math.ceil((list.length * DELAY) / 1000)} 秒`);
    console.log('\n[dry-run] 未发送任何邮件。');
    return;
  }

  if (list.length === 0) {
    console.log('没有可发送的收件人。');
    return;
  }

  console.log(`\n限速：单封间隔 ${DELAY}ms，预计 ${Math.ceil((list.length * DELAY) / 1000)} 秒\n`);

  let ok = 0;
  let fail = 0;
  const failed = [];
  const doneList = [];

  for (let i = 0; i < list.length; ++i) {
    const r = list[i];
    const html = buildHtml(r.username);
    const text = buildText(r.username);
    let sent = false;
    let lastErr = '';

    for (let attempt = 1; attempt <= 3 && !sent; ++attempt) {
      try {
        await transporter.sendMail({
          from: FROM,
          to: r.email,
          replyTo: REPLY_TO || undefined,
          subject: SUBJECT,
          text,
          html,
        });
        sent = true;
      } catch (e) {
        lastErr = (e && (e.response || e.message)) || String(e);
        const code = e && e.responseCode;
        // 永久错误直接放弃，重试只会白烧额度
        if (code === 550 || /no such user|invalid recipient|recipient address rejected|mailbox not found/i.test(String(lastErr))) break;
        if (code >= 500 && code < 600) break;
        if (attempt < 3) await new Promise((res) => setTimeout(res, 1500 * attempt));
      }
    }

    if (sent) {
      ok++;
      doneList.push(r.email);
      console.log(`[${i + 1}/${list.length}] OK   ${r.email}`);
      // ⚠️ 必须与「本次开跑前已记录的」合并，不能直接覆盖成 doneList.slice()。
      //    覆盖会把上一轮（或被 Ctrl-C 打断的上一轮）已发的记录全部抹掉，
      //    于是下次 --resume 会把那些已经收过信的人再发一遍。
      if (i % 10 === 9) {
        progress.done = Array.from(new Set([...(progress.done || []), ...doneList]));
        saveProgress(progress);
      }
    } else {
      fail++;
      failed.push(`${r.email}: ${lastErr}`);
      console.log(`[${i + 1}/${list.length}] FAIL ${r.email} — ${lastErr}`);
    }

    if (i < list.length - 1) await new Promise((res) => setTimeout(res, DELAY));
  }

  const merged = Array.from(new Set([...(progress.done || []), ...doneList]));
  saveProgress({ done: merged, finishedAt: new Date().toISOString(), ok, fail });

  console.log(`\n完成：成功 ${ok}，失败 ${fail}，共 ${list.length}`);
  if (failed.length) {
    console.log('\n失败清单：');
    failed.forEach((f) => console.log('  ' + f));
    console.log('\n补发：node send-ui-survey.js --send --resume');
  }
}

main().catch((e) => { console.error('FATAL:', e); process.exit(1); });
