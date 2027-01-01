/* ==========================================================================
   KunClient 控制台 · 全部逻辑（单文件，无构建步骤）
   --------------------------------------------------------------------------
   结构：一个 IIFE，分区注释。没有 import/export，没有打包器，
   由 index.html 用 <script src="./console.js" defer> 直接加载。

   纪律（沿用老控制台，别退化）：
     · 所有交互走 data-act + 事件委托，页面里**不写 onclick**；
     · 服务端返回的字符串进 innerHTML 前一律 esc()；
     · 401 只在「本来带 token」时收口成登录过期；
     · 接口路径一律写 /api/xxx（服务端内部重写到 /api/v2/xxx）。
   ========================================================================== */
(function () {
  'use strict';

  /* ══════════════════════════════════════════════════════════════════════════
     §0  常量
     ══════════════════════════════════════════════════════════════════════════ */

  /* 法务版本号。必须与 server.js 的 LEGAL_VERSION 一致（改一边就要改另一边）。 */
  var LEGAL_VERSION = 8; // 免费版条款（2026-12-04），与 server.js 一致

  /* 2026-10-21：代理（agent）角色已删除。2026-12-29：新增 subscriber（订阅用户，rank 1，
     由订阅状态自动授予/收回，权限与普通用户相同）。数值与服务端 server.js 的 ROLE_RANK 逐字一致。 */
  var ROLE_RANK = { user: 0, subscriber: 1, admin: 2, developer: 3 };
  var ROLE_LABEL = { user: '普通用户', subscriber: '订阅用户', admin: '管理员', developer: '开发者' };
  var ROLE_BADGE = { user: '', subscriber: 'ok', admin: 'info', developer: 'warn' };

  /* 环境信号码 → 中文。码名必须与 server.js 的 ENV_SIGNAL_LEVEL 逐字一致。 */
  var ENV_SIGNAL_CN = {
    challenge_fail: '客户端被修改或版本不对',
    nonce_invalid: '上报凭据无效（重复或过期）',
    multi_instance: '同一账号多开',
    bad_hmac: '数据校验失败（疑似被篡改）',
    integrity_fail: '客户端文件被改动',
    debug_bypassed: '反调试被绕过',
    inline_hook: '客户端被注入 Hook',
    injected_module: '加载了可疑第三方模块',
    intercept_tool: '电脑上开着抓包工具',
    proxy_intercept: '系统代理被改到抓包端口',
    root_ca_injected: '系统装了抓包根证书',
    known_tool: '装着逆向/调试工具',
    debugger: '调试器',
    vm: '虚拟机',
    suspicious_module: '可疑模块',
    remote_session: '远程桌面会话'
  };

  /* 2026-11-17：控制台下载入口与官网统一 —— 不再直链 .exe/.7z，
     全部指向 QQ 群【Kun awa Client qwq】（群文件即最新安装包）。
     与官网 _archive/website/src/lib/data.ts 的 QQ_GROUP_URL 保持一致。 */
  var QQ_GROUP_URL = 'https://qun.qq.com/universal-share/share?ac=1&authKey=jxLMeVhuhf6AgmaNQRkXj8dS%2BJNqqjP4XQFIupUhIMYQ4ahE1gxV4lkBuusp1fPN&busi_data=eyJncm91cENvZGUiOiIxMTMxMjA4MDQwIiwidG9rZW4iOiJwZ1dUWmh3WVphT1U1MmNGSElUbXNTRVMrMTV6OTdFREgrUk5Ub3U0elBDTFhxOStrSlVQYTR6OG5XUjUwZFVXIiwidWluIjoiMTQ5NzI1NTc5OSJ9&data=tSM1aKaM9O-dAn_iGh8SqOIeltMPAiJR6PljbqJznlIrmlguX7F8YKsqf6IMY5tQ2HcyLYN9YoROwUJVt3SuBQ&svctype=4&tempid=h5_group_info';

  /* 导航模型：三组（工作台 / 账号 / 管理）。管理项按 rank 过滤，封禁收在 rank 3。 */
  var NAV = [
    {
      group: '工作台',
      items: [
        { route: 'overview', label: '概览', abbr: 'O', icon: 'home' },
        /* 订阅（2026-12-19）：普通用户看自己的订阅状态、去爱发电开通、绑定昵称、认领订单、兑换码 */
        { route: 'subscription', label: '订阅', abbr: 'S', icon: 'crown' },
        { route: 'keys', label: '密钥', abbr: 'K', icon: 'key' },
        /* 刷机记录：普通用户看自己的，跨设备可查（跟账号走） */
        { route: 'flash', label: '刷机记录', abbr: 'R', icon: 'activity' },
        { route: 'feedback', label: '反馈', abbr: 'F', icon: 'message' }
      ]
    },
    {
      group: '账号',
      items: [
        { route: 'account/profile', label: '资料', abbr: 'U', icon: 'user' },
        { route: 'account/prefs', label: '偏好', abbr: 'P', icon: 'sliders' },
        { route: 'account/security', label: '登录与安全', abbr: 'L', icon: 'shield' }
      ]
    },
    {
      group: '管理',
      items: [
        { route: 'admin/ops', label: '运营', abbr: 'A', icon: 'chart', rank: 2 },
        /* 订阅（2026-12-18）：套餐订单 / 爱发电待认领 / 手动开通 */
        { route: 'admin/subscriptions', label: '订阅', abbr: 'S', icon: 'crown', rank: 2 },
        /* 刷机记录：管理员可看全部账号的操作回溯（含失败原因、耗时、设备） */
        { route: 'admin/flash', label: '刷机记录', abbr: 'R', icon: 'activity', rank: 2 },
        { route: 'admin/users', label: '用户', abbr: 'U', icon: 'users', rank: 2 },
        { route: 'admin/security', label: '安全', abbr: 'S', icon: 'shieldCheck', rank: 2 },
        /* 封禁中心：账号处置 + 来源 IP，权限收在开发者（rank 3），侧栏对管理员不可见 */
        { route: 'admin/bans', label: '封禁', abbr: 'B', icon: 'shieldCheck', rank: 3 }
      ]
    }
  ];

  /* ══════════════════════════════════════════════════════════════════════════
     §1  状态与纯函数
     ══════════════════════════════════════════════════════════════════════════ */

  var state = {
    token: readLS('kun_token') || '',
    me: null,
    /* 由 /api/users 回传的 actorRank：管理员/开发者各自的实际等级。
       ME.role 是账号角色，两者理论上一致，但列表接口才是权威（服务端算的）。 */
    actorRank: 0,
    rail: readLS('kun_rail') === 'min' ? 'min' : 'wide',
    route: '',
    /* 各页缓存 */
    keys: [],
    envReports: [],
    envLevel: '',
    appeals: [],
    appealStatus: '',
    clientLogs: [],
    banAccounts: [],
    bannedIps: [],
    envBans: [],
    envBanCounts: {},
    retention: 30,
    newKey: ''
  };

  function readLS(k) { try { return localStorage.getItem(k); } catch (e) { return null; } }
  function writeLS(k, v) { try { localStorage.setItem(k, v); } catch (e) { /* 隐私模式忽略 */ } }
  function removeLS(k) { try { localStorage.removeItem(k); } catch (e) { /* 同上 */ } }

  function rankOf(role) { return ROLE_RANK[role] === undefined ? 0 : ROLE_RANK[role]; }
  function myRank() { return rankOf(state.me && state.me.role); }
  function isDev() { return myRank() >= 3; }

  function setMe(u) {
    state.me = Object.assign({}, state.me, u || {});
    if (state.me.role) state.actorRank = rankOf(state.me.role);
  }

  function saveSession(d) {
    state.token = (d && d.token) || '';
    state.me = {
      username: d && d.username,
      role: d && d.role,
      signature: (d && d.signature) || ''
    };
    state.actorRank = rankOf(state.me.role);
    writeLS('kun_token', state.token);
    writeLS('kun_me', JSON.stringify(state.me));
  }

  function clearSession() {
    state.token = '';
    state.me = null;
    state.actorRank = 0;
    removeLS('kun_token');
    removeLS('kun_me');
  }

  function setRail(v) {
    state.rail = v === 'min' ? 'min' : 'wide';
    writeLS('kun_rail', state.rail);
  }

  /**
   * 信号码 → 人话（封禁原因 / 环境告警共用）。
   *
   * 服务端存进 ban_reason 的写法有四种：
   *   "intercept_tool: 明细"、"proxy_intercept ×3: 明细"、
   *   "root_ca_injected 组合命中（24h 内 >=2 类…）"、"手动封禁"
   * 所以只能用 startsWith 匹配信号码，**不能按冒号切第一段**（后两种切不出来）。
   * 命中后只替换信号码、保留明细 —— 运维排查时明细（端口号 / 进程名 / 证书名）
   * 才是真正有用的部分。
   */
  function friendlySignalReason(raw) {
    var s = String(raw == null ? '' : raw).trim();
    var keys = Object.keys(ENV_SIGNAL_CN);
    for (var i = 0; i < keys.length; i++) {
      var k = keys[i];
      if (s === k) return ENV_SIGNAL_CN[k];
      if (s.indexOf(k + ':') === 0 || s.indexOf(k + ' ') === 0 || s.indexOf(k + '（') === 0) {
        return s.replace(k, ENV_SIGNAL_CN[k]);
      }
    }
    return s;
  }

  /* 用户名校验的唯一出口。与 server.js 的 usernameError() 一一对应：
     **先判纯数字、再判字符集**。\d 只认 ASCII，全角 １２３ 会漏过去，
     所以纯数字判定用 Unicode 属性类。 */
  var USERNAME_RE = /^[\u4e00-\u9fffA-Za-z0-9_.\-@]{2,24}$/;
  var USERNAME_ALL_DIGITS_MSG = '用户名不能是纯数字，请混入字母、中文或下划线（例如 kun123）';
  function usernameErr(u) {
    var s = String(u == null ? '' : u).trim();
    if (s && /^[\p{Nd}\p{Nl}\p{No}]+$/u.test(s)) return USERNAME_ALL_DIGITS_MSG;
    if (!USERNAME_RE.test(s)) return '用户名需 2-24 位，支持中文、字母、数字、下划线、中划线、点和 @';
    return null;
  }

  /* ══════════════════════════════════════════════════════════════════════════
     §2  请求层：统一带 token、统一错误对象、401 统一收口
     ══════════════════════════════════════════════════════════════════════════ */

  function ApiError(message, extra) {
    this.name = 'ApiError';
    this.message = message;
    var e = extra || {};
    this.code = e.code;
    this.status = e.status;
    this.data = e.data;
  }
  ApiError.prototype = Object.create(Error.prototype);
  ApiError.prototype.constructor = ApiError;

  function api(path, method, body) {
    var m = method || 'GET';
    var opt = { method: m, headers: { 'Content-Type': 'application/json' } };
    if (state.token) opt.headers.Authorization = 'Bearer ' + state.token;
    if (body !== undefined) opt.body = JSON.stringify(body);

    return fetch('/api' + path, opt).then(function (res) {
      return res.json().catch(function () { return {}; }).then(function (json) {
        /* 401 只在「本来带着 token」时才当成登录过期。
           登录接口密码错也是 401，但那时 state.token 为空，必须原样把服务端文案抛给调用方。 */
        if (res.status === 401 && state.token) {
          clearSession();
          window.dispatchEvent(new CustomEvent('kun:unauthorized'));
          throw new ApiError('登录已过期，请重新登录', { status: 401 });
        }
        if (!json.success) {
          throw new ApiError(json.message || '请求失败', {
            code: json.code, status: res.status, data: json.data
          });
        }
        return json;
      });
    }, function () {
      throw new ApiError('网络错误，请稍后重试');
    });
  }

  /** 需要原始响应的场景（下载日志包）。 */
  function apiBlob(path) {
    return fetch('/api' + path, {
      headers: state.token ? { Authorization: 'Bearer ' + state.token } : {}
    }).then(function (res) {
      if (!res.ok) throw new ApiError('下载失败：HTTP ' + res.status, { status: res.status });
      return res.blob();
    });
  }

  /** 公开接口（不需要 token，也不走 401 收口）：站点口径、版本号。 */
  function publicJson(path) {
    return fetch(path).then(function (r) { return r.json(); }).catch(function () { return null; });
  }

  /* ══════════════════════════════════════════════════════════════════════════
     §3  UI 原语：图标 / 格式化 / toast / 弹窗 / 确认框 / 忙态 / 复制
     ══════════════════════════════════════════════════════════════════════════ */

  /* 图标：24×24 线性，统一 1.8 描边 */
  var PATHS = {
    home: '<path d="M3 10.5L12 3l9 7.5M5.5 9.5V21h5v-5.5h3V21h5V9.5"/>',
    key: '<circle cx="8" cy="15" r="4.2"/><path d="M11 12L20.5 2.5M16.5 6.5l3 3M19 4l2.5 2.5"/>',
    message: '<path d="M4 4h16v12H9l-5 4z"/>',
    user: '<circle cx="12" cy="8" r="4"/><path d="M4.5 21c.5-4.4 3.8-6.5 7.5-6.5s7 2.1 7.5 6.5"/>',
    crown: '<path d="M3 8l4.5 4L12 5l4.5 7L21 8l-1.6 11H4.6z"/>',
    shield: '<path d="M12 3l8 3v6c0 4.8-3.4 8-8 9-4.6-1-8-4.2-8-9V6z"/>',
    shieldCheck: '<path d="M12 3l8 3v6c0 4.8-3.4 8-8 9-4.6-1-8-4.2-8-9V6z"/><path d="M8.5 12l2.5 2.5 4.5-5"/>',
    chart: '<path d="M4 20V10M10 20V4M16 20v-7M22 20H2"/>',
    activity: '<path d="M3 12h3.5l2.2-6.5L12.5 18l2.3-6H21"/>',
    users: '<circle cx="9" cy="8" r="3.4"/><path d="M2.5 20c.4-3.7 3-5.5 6.5-5.5s6.1 1.8 6.5 5.5"/><path d="M16 5.2a3.4 3.4 0 0 1 0 6.6M18 14.6c2.2.5 3.4 2.3 3.6 5.4"/>',
    ticket: '<path d="M3 9V6h18v3a3 3 0 0 0 0 6v3H3v-3a3 3 0 0 0 0-6z"/><path d="M12 8v1M12 12v1M12 16v1"/>',
    search: '<circle cx="11" cy="11" r="7"/><path d="M16.5 16.5L21 21"/>',
    plus: '<path d="M12 5v14M5 12h14"/>',
    refresh: '<path d="M20.5 12a8.5 8.5 0 1 1-2.5-6M20.5 3.5V10h-6.5"/>',
    copy: '<rect x="9" y="9" width="11" height="11" rx="1.6"/><path d="M5 15V5h10"/>',
    check: '<path d="M4.5 12.5l4.5 4.5L19.5 6.5"/>',
    x: '<path d="M6 6l12 12M18 6L6 18"/>',
    external: '<path d="M14 4h6v6M20 4l-9 9"/><path d="M18 14v6H4V6h6"/>',
    logout: '<path d="M12 3v8M6.3 6.5a8 8 0 1 0 11.4 0"/>',
    alert: '<path d="M12 3.5l9 16H3z"/><path d="M12 9.5v4.5"/><circle cx="12" cy="17" r=".6" fill="currentColor"/>',
    filter: '<path d="M4 5h16l-6.2 7.2V19l-3.6 2v-8.8z"/>',
    clock: '<circle cx="12" cy="12" r="8.5"/><path d="M12 7v5.2l3.4 2"/>',
    file: '<path d="M6 3h8l4 4v14H6z"/><path d="M14 3v4h4"/>',
    sliders: '<path d="M4 7h16M4 12h16M4 17h16"/><circle cx="9" cy="7" r="2"/><circle cx="15" cy="12" r="2"/><circle cx="8" cy="17" r="2"/>',
    zap: '<path d="M13.5 2.5L4 14h6l-1 7.5L20 10h-6z"/>',
    inbox: '<path d="M3 12.5L5.8 4h12.4L21 12.5V20H3z"/><path d="M3 12.5h5l1.6 2.6h4.8l1.6-2.6h5"/>',
    dot: '<circle cx="12" cy="12" r="3" fill="currentColor" stroke="none"/>'
  };

  function icon(name, size) {
    var s = size || 15;
    return '<svg viewBox="0 0 24 24" width="' + s + '" height="' + s + '" fill="none" stroke="currentColor"' +
      ' stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' +
      (PATHS[name] || PATHS.dot) + '</svg>';
  }

  var ESC_MAP = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' };
  function esc(s) {
    return String(s == null ? '' : s).replace(/[&<>"']/g, function (c) { return ESC_MAP[c]; });
  }

  function fmtDate(t) {
    if (!t) return '—';
    var s = String(t);
    var d = new Date(s.indexOf('T') >= 0 || s.indexOf('Z') >= 0 ? s : s.replace(' ', 'T') + 'Z');
    if (isNaN(d)) return s;
    var p = function (n) { return String(n).padStart(2, '0'); };
    return d.getFullYear() + '-' + p(d.getMonth() + 1) + '-' + p(d.getDate()) +
      ' ' + p(d.getHours()) + ':' + p(d.getMinutes());
  }

  function fmtSize(n) {
    var b = Number(n) || 0;
    if (!b) return '—';
    var u = ['B', 'KB', 'MB', 'GB'];
    var v = b, i = 0;
    while (v >= 1024 && i < u.length - 1) { v /= 1024; i++; }
    return (i ? v.toFixed(1) : v) + ' ' + u[i];
  }

  function badge(text, kind) {
    return '<span class="badge ' + (kind || '') + '">' + esc(text) + '</span>';
  }

  function empty(title, sub, iconName) {
    return '<div class="empty">' + icon(iconName || 'inbox', 22) +
      '<b>' + esc(title) + '</b>' + (sub ? esc(sub) : '') + '</div>';
  }

  function loading(text) {
    return '<div class="empty"><span class="skeleton" style="width:120px;margin:0 auto 10px"></span>' +
      esc(text || '加载中…') + '</div>';
  }

  /* ── Toast ─────────────────────────────────────────────────────────────── */
  var TOAST_ICON = { ok: 'check', err: 'alert', warn: 'alert', '': 'dot' };

  function toast(msg, kind) {
    var root = document.getElementById('toasts');
    if (!root) return;
    var k = kind || '';
    var node = document.createElement('div');
    node.className = 'toast ' + k;
    node.innerHTML = '<span class="ic">' + icon(TOAST_ICON[k] || 'dot', 15) + '</span><span>' + esc(msg) + '</span>';
    root.appendChild(node);
    while (root.children.length > 4) root.removeChild(root.firstChild);
    var life = k === 'err' ? 4200 : 2600;
    setTimeout(function () {
      node.classList.add('out');
      setTimeout(function () { node.remove(); }, 200);
    }, life);
  }

  /* ── 弹窗 ─────────────────────────────────────────────────────────────── */
  var modalStack = [];

  document.addEventListener('keydown', function (e) {
    if (e.key !== 'Escape') return;
    var top = modalStack[modalStack.length - 1];
    if (top && top.dismissable) {
      e.stopPropagation();
      top.close();
    }
  }, true);

  function openModal(o) {
    var root = document.getElementById('modalRoot');
    var mask = document.createElement('div');
    mask.className = 'mask';
    var wide = o.width === 'wide' ? ' wide' : (o.width === 'narrow' ? ' narrow' : '');
    mask.innerHTML =
      '<div class="modal' + wide + '" role="dialog" aria-modal="true">' +
        '<div class="modal-h"><span class="t">' + esc(o.title || '') + '</span>' +
          '<button class="icon-btn x" data-x aria-label="关闭">' + icon('x', 15) + '</button></div>' +
        '<div class="modal-b"></div>' +
        (o.footer ? '<div class="modal-f">' + o.footer + '</div>' : '') +
      '</div>';
    var box = mask.querySelector('.modal');
    var body = mask.querySelector('.modal-b');
    var foot = mask.querySelector('.modal-f');
    body.innerHTML = o.body || '';

    var closed = false;
    var handle = {
      el: box,
      body: body,
      footer: foot,
      close: function () {
        if (closed) return;
        closed = true;
        var i = modalStack.indexOf(handle);
        if (i >= 0) modalStack.splice(i, 1);
        mask.remove();
        if (!modalStack.length) document.body.style.overflow = '';
        if (o.onClose) o.onClose();
      }
    };
    handle.dismissable = o.dismissable !== false;

    mask.addEventListener('mousedown', function (e) {
      if (e.target === mask && handle.dismissable) handle.close();
    });
    mask.querySelector('[data-x]').addEventListener('click', function () { handle.close(); });

    root.appendChild(mask);
    document.body.style.overflow = 'hidden';
    modalStack.push(handle);
    if (o.onMount) o.onMount(handle);
    var focusable = box.querySelector('input, select, textarea, .btn.solid');
    if (focusable) setTimeout(function () { focusable.focus(); }, 30);
    return handle;
  }

  /** Promise 版确认框（替代原生 confirm）。 */
  function confirmDialog(o) {
    var opt = typeof o === 'string' ? { message: o } : (o || {});
    return new Promise(function (resolve) {
      var done = false;
      var finish = function (v) {
        if (done) return;
        done = true;
        resolve(v);
      };
      var m = openModal({
        title: opt.title || '确认操作',
        width: 'narrow',
        body: '<p style="font-size:12.5px;line-height:1.75;color:var(--ink-2);white-space:pre-wrap">' +
          esc(opt.message || '') + '</p>',
        footer: '<div class="sp"></div><button class="btn" data-no>取消</button>' +
          '<button class="btn ' + (opt.danger ? 'danger' : 'solid') + '" data-yes>' +
          esc(opt.okText || '确认') + '</button>',
        onClose: function () { finish(false); }
      });
      m.footer.querySelector('[data-no]').addEventListener('click', function () { m.close(); });
      m.footer.querySelector('[data-yes]').addEventListener('click', function () {
        finish(true);
        m.close();
      });
      setTimeout(function () {
        var b = m.footer.querySelector('[data-yes]');
        if (b) b.focus();
      }, 30);
    });
  }

  /* ── 按钮忙态 ─────────────────────────────────────────────────────────── */
  function busy(btn, on, text) {
    if (!btn) return;
    if (on) {
      if (!btn.dataset.idleText) btn.dataset.idleText = btn.textContent.trim();
      btn.disabled = true;
      if (text) btn.textContent = text;
    } else {
      btn.disabled = false;
      if (btn.dataset.idleText) {
        btn.textContent = btn.dataset.idleText;
        delete btn.dataset.idleText;
      } else if (text) {
        btn.textContent = text;
      }
    }
  }

  /** 发送验证码倒计时：按钮禁用 60 秒，显示剩余秒数。 */
  function countdown(btn, base, seconds) {
    if (!btn) return;
    var s = seconds || 60;
    var label = base || '重新发送';
    btn.disabled = true;
    btn.textContent = s + 's';
    clearInterval(btn._cd);
    btn._cd = setInterval(function () {
      s -= 1;
      if (s <= 0) {
        clearInterval(btn._cd);
        btn.disabled = false;
        btn.textContent = label;
      } else {
        btn.textContent = s + 's';
      }
    }, 1000);
  }

  /* ── 复制 ─────────────────────────────────────────────────────────────── */
  function copyText(text, okMsg) {
    var s = String(text == null ? '' : text);
    var fallback = function () {
      try {
        var ta = document.createElement('textarea');
        ta.value = s;
        ta.style.cssText = 'position:fixed;top:-999px;opacity:0';
        document.body.appendChild(ta);
        ta.select();
        document.execCommand('copy');
        ta.remove();
        toast(okMsg || '已复制到剪贴板', 'ok');
      } catch (e) {
        toast('复制失败，请手动选中', 'err');
      }
    };
    if (navigator.clipboard && window.isSecureContext) {
      navigator.clipboard.writeText(s).then(function () {
        toast(okMsg || '已复制到剪贴板', 'ok');
      }, fallback);
    } else {
      fallback();
    }
  }

  /* ── 小组件 ───────────────────────────────────────────────────────────── */
  function statCell(label, value, opts) {
    var o = opts || {};
    return '<div class="stat"><div class="k">' + esc(label) + '</div>' +
      '<div class="v ' + (o.cls || '') + '">' + (o.html ? value : esc(value)) + '</div></div>';
  }

  function switchRow(title, desc, on, actName, attrs) {
    return '<div class="set-row"><div style="flex:1;min-width:0">' +
      '<div class="t">' + title + '</div>' + (desc ? '<div class="d">' + desc + '</div>' : '') + '</div>' +
      '<button class="sw ' + (on ? 'on' : '') + '" data-act="' + actName + '" ' + (attrs || '') +
      ' role="switch" aria-checked="' + (on ? 'true' : 'false') + '"></button></div>';
  }

  /* ══════════════════════════════════════════════════════════════════════════
     §4  动作注册表（data-act → 处理函数）
     ══════════════════════════════════════════════════════════════════════════ */

  var ACTIONS = Object.create(null);

  function act(name, fn) { ACTIONS[name] = fn; }

  function runAction(actionName, node, e) {
    var fn = ACTIONS[actionName];
    if (!fn) {
      if (window.console) console.warn('[console] 未注册的动作：' + actionName);
      return;
    }
    try {
      fn(node, e);
    } catch (err) {
      if (window.console) console.error('[console] 动作执行失败：' + actionName, err);
    }
  }

  function bindActions(root) {
    root.addEventListener('click', function (e) {
      var node = e.target.closest('[data-act]');
      if (!node || node.disabled) return;
      if (node.dataset.act === 'noop') { e.preventDefault(); return; }
      e.preventDefault();
      runAction(node.dataset.act, node, e);
    });
    root.addEventListener('change', function (e) {
      var node = e.target.closest('[data-change]');
      if (!node) return;
      runAction(node.dataset.change, node, e);
    });
    root.addEventListener('input', function (e) {
      var node = e.target.closest('[data-input]');
      if (!node) return;
      runAction(node.dataset.input, node, e);
    });
    root.addEventListener('submit', function (e) {
      var node = e.target.closest('[data-submit]');
      if (!node) return;
      e.preventDefault();
      runAction(node.dataset.submit, node, e);
    });
  }

  act('noop', function () {});

  /* ══════════════════════════════════════════════════════════════════════════
     §5  骨架片段：页头 / 面板 / 读数条
     ══════════════════════════════════════════════════════════════════════════ */

  function pageHead(o) {
    var opt = o || {};
    return '<div class="phead">' +
      '<div><h1>' + (opt.title || '') + '</h1>' +
      (opt.sub ? '<div class="sub">' + opt.sub + '</div>' : '') + '</div>' +
      '<span class="sp"></span>' +
      (opt.actions ? '<div class="actions">' + opt.actions + '</div>' : '') +
      '</div>';
  }

  function card(o) {
    var opt = o || {};
    var cls = 'panel-b' + (opt.flush ? ' flush' : '') + (opt.tight ? ' tight' : '');
    return '<section class="panel"' + (opt.id ? ' id="' + opt.id + '"' : '') + '>' +
      (opt.title
        ? '<div class="panel-h"><div class="ht">' +
            '<div class="t">' + opt.title + '</div>' +
            (opt.desc ? '<div class="d">' + opt.desc + '</div>' : '') +
          '</div>' +
          (opt.actions ? '<div class="h-actions">' + opt.actions + '</div>' : '') + '</div>'
        : '') +
      '<div class="' + cls + '">' + (opt.body || '') + '</div>' +
      (opt.footer ? '<div class="panel-f">' + opt.footer + '</div>' : '') +
      '</section>';
  }

  function stats(cells) {
    return '<div class="stats">' + cells.join('') + '</div>';
  }

  /* ══════════════════════════════════════════════════════════════════════════
     §6  外壳：侧栏、路由、面包屑、用户信息、用户菜单、命令面板
     ══════════════════════════════════════════════════════════════════════════ */

  var ROUTES = {};
  var hooks = { onLogout: null };

  var el = {
    login: null, app: null, rail: null, view: null, inner: null,
    crumb: null, whoAv: null, whoName: null, whoRole: null
  };

  function initShell() {
    el.login = document.getElementById('loginView');
    el.app = document.getElementById('appView');
    el.rail = document.getElementById('railNav');
    el.view = document.getElementById('view');
    el.inner = document.getElementById('viewInner');
    el.crumb = document.getElementById('crumb');
    el.whoAv = document.getElementById('whoAv');
    el.whoName = document.getElementById('whoName');
    el.whoRole = document.getElementById('whoRole');

    el.app.setAttribute('data-rail', state.rail);
    document.documentElement.setAttribute('data-rail', state.rail);
    syncRailToggle();

    window.addEventListener('hashchange', function () { if (!el.app.hidden) renderRoute(); });
    document.addEventListener('click', function (e) {
      if (!e.target.closest || !e.target.closest('.tn-group')) closeNavGroups();
    });
    document.addEventListener('keydown', function (e) {
      if (e.key === 'Escape') closeNavGroups();
      if ((e.ctrlKey || e.metaKey) && String(e.key).toLowerCase() === 'k') {
        e.preventDefault();
        if (!el.app.hidden) openPalette();
      }
    });
    window.addEventListener('kun:unauthorized', function () {
      clearSession();
      showLoginView();
      toast('登录已过期，请重新登录', 'err');
    });
  }

  function showLoginView() {
    el.login.hidden = false;
    el.app.hidden = true;
    document.title = 'KunClient 控制台';
    if (hooks.onLogout) hooks.onLogout();
  }

  function showAppView() {
    el.login.hidden = true;
    el.app.hidden = false;
  }

  function renderRail() {
    var rank = myRank();
    var active = currentRoute();
    el.rail.innerHTML = NAV.map(function (g) {
      var items = g.items.filter(function (it) { return rank >= (it.rank || 0); });
      if (!items.length) return '';
      /* 工作台是高频入口：直接铺在顶栏；账号 / 管理收进下拉，保持顶栏只有一行。 */
      if (g.group === '工作台') {
        return items.map(function (it) {
          var on = it.route === active;
          return '<button class="tn-link' + (on ? ' on' : '') + '" data-act="nav.go" data-route="' +
            it.route + '" title="' + esc(it.label) + '"' + (on ? ' aria-current="page"' : '') + '>' +
            esc(it.label) + '</button>';
        }).join('');
      }
      var hasOn = items.some(function (it) { return it.route === active; });
      return '<div class="tn-group' + (hasOn ? ' active' : '') + '">' +
        '<button class="tn-group-btn" data-act="nav.group" aria-haspopup="true" aria-expanded="false">' +
          esc(g.group) +
          '<svg viewBox="0 0 24 24" width="12" height="12" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M6 9l6 6 6-6"/></svg>' +
        '</button>' +
        '<div class="tn-drop" role="menu">' +
          items.map(function (it) {
            var on = it.route === active;
            return '<button class="tn-item' + (on ? ' on' : '') + '" role="menuitem" data-act="nav.go" data-route="' +
              it.route + '"' + (on ? ' aria-current="page"' : '') + '>' +
              '<span class="tn-ic">' + esc(it.abbr) + '</span><span>' + esc(it.label) + '</span></button>';
          }).join('') +
        '</div>' +
      '</div>';
    }).join('');
  }

  function closeNavGroups(except) {
    Array.prototype.forEach.call(document.querySelectorAll('.tn-group.open'), function (g) {
      if (g === except) return;
      g.classList.remove('open');
      var b = g.querySelector('.tn-group-btn');
      if (b) b.setAttribute('aria-expanded', 'false');
    });
  }

  function setCrumb(def) {
    var group = def.group || '';
    el.crumb.innerHTML = '<span>控制台</span>' +
      (group ? '<span class="sep">/</span><span>' + esc(group) + '</span>' : '') +
      '<span class="sep">/</span><b>' + esc(def.label || def.title || '') + '</b>';
  }

  function currentRoute() {
    var h = location.hash.replace(/^#\/?/, '').replace(/\/$/, '');
    return ROUTES[h] ? h : 'overview';
  }

  function go(route, opts) {
    var o = opts || {};
    var target = ROUTES[route] ? route : 'overview';
    if (o.replace) {
      history.replaceState(null, '', location.pathname + location.search + '#/' + target);
      if (!el.app.hidden) renderRoute();
      return;
    }
    if (currentRoute() === target && location.hash) {
      renderRoute();
      return;
    }
    location.hash = '#/' + target;
  }

  function refresh() { renderRoute(); }

  function renderRoute() {
    var route = currentRoute();
    var def = ROUTES[route];
    if (!def) { go('overview', { replace: true }); return; }
    if (myRank() < (def.rank || 0)) {
      toast('权限不足，无法访问该页面', 'err');
      go('overview', { replace: true });
      return;
    }
    state.route = route;
    renderRail();
    setCrumb(def);
    document.title = (def.label || def.title || '控制台') + ' · KunClient';
    el.inner.innerHTML = '';
    el.view.scrollTop = 0;
    return Promise.resolve().then(function () {
      return def.render({ el: el.inner, route: route });
    }).then(function () {
      /* 路由切换完成后再触发进场动效 —— 此时内容已经在 DOM 里 */
      ANIM.enterView();
    }).catch(function (e) {
      el.inner.innerHTML = '<div class="panel"><div class="empty">' +
        '<b>页面加载失败</b>' + esc(e && e.message ? e.message : '未知错误') + '</div></div>';
    });
  }

  function paintWho() {
    var me = state.me || {};
    el.whoName.textContent = me.username || '-';
    el.whoRole.textContent = ROLE_LABEL[me.role] || '普通用户';
    renderAvatar(el.whoAv, 26);
  }

  function renderAvatar(node, size) {
    if (!node) return;
    var me = state.me || {};
    node.style.width = (size || 26) + 'px';
    node.style.height = (size || 26) + 'px';
    if (me.avatar) {
      node.innerHTML = '<img src="' + esc(me.avatar) + '" alt="">';
    } else {
      node.textContent = String(me.username || '?').slice(0, 1).toUpperCase();
    }
  }

  /** 改用户名 / 改密码后服务端会让旧 token 失效：这里统一收口，回到登录页。 */
  function forceLogout(msg) {
    clearSession();
    showLoginView();
    if (msg) toast(msg);
  }

  function enterApp() {
    return api('/profile').then(function (j) {
      setMe(j.data);
      showAppView();
      paintWho();
      renderRail();
      if (!location.hash) go('overview', { replace: true });
      else renderRoute();
      return true;
    }, function () {
      clearSession();
      showLoginView();
      return false;
    });
  }

  function syncRailToggle() {
    var btn = document.querySelector('[data-act="shell.rail"]');
    if (!btn) return;
    var title = state.rail === 'min' ? '展开侧栏' : '收起侧栏';
    btn.title = title;
    btn.setAttribute('aria-label', title);
    btn.style.transform = state.rail === 'min' ? 'rotate(180deg)' : '';
  }

  function toggleRail() {
    setRail(state.rail === 'min' ? 'wide' : 'min');
    document.documentElement.setAttribute('data-rail', state.rail);
    el.app.setAttribute('data-rail', state.rail);
    syncRailToggle();
  }

  function logout() {
    return confirmDialog({
      title: '退出登录',
      message: '退出后需要重新输入密码才能进入控制台。',
      okText: '退出'
    }).then(function (ok) {
      if (!ok) return;
      clearSession();
      showLoginView();
      toast('已退出登录');
    });
  }

  /* ── 用户菜单 ─────────────────────────────────────────────────────────── */
  var menuEl = null;
  function closeMenu() {
    if (menuEl) { menuEl.remove(); menuEl = null; }
  }

  function openUserMenu(anchor) {
    closeMenu();
    var m = document.createElement('div');
    m.className = 'menu';
    m.innerHTML =
      '<button class="menu-item" data-m="account">' + icon('user', 14) + '账号设置</button>' +
      '<button class="menu-item" data-m="copyid">' + icon('copy', 14) + '复制我的 ID</button>' +
      '<div class="menu-sep"></div>' +
      '<button class="menu-item danger" data-m="logout">' + icon('logout', 14) + '退出登录</button>';
    document.body.appendChild(m);
    var r = anchor.getBoundingClientRect();
    m.style.top = (r.bottom + 6) + 'px';
    m.style.right = Math.max(8, window.innerWidth - r.right) + 'px';
    menuEl = m;

    m.addEventListener('click', function (e) {
      var b = e.target.closest('[data-m]');
      if (!b) return;
      var k = b.dataset.m;
      closeMenu();
      if (k === 'account') go('account/profile');
      if (k === 'copyid') {
        var id = state.me && state.me.id;
        if (id) copyText('#' + id, '已复制 #' + id);
      }
      if (k === 'logout') logout();
    });
    setTimeout(function () {
      document.addEventListener('mousedown', function outside(ev) {
        if (!m.contains(ev.target)) { closeMenu(); document.removeEventListener('mousedown', outside); }
      });
    }, 0);
  }

  /* ── 命令面板 Ctrl K ──────────────────────────────────────────────────── */
  var paletteOpen = false;

  function paletteItems() {
    var rank = myRank();
    var out = [];
    NAV.forEach(function (g) {
      g.items.filter(function (it) { return rank >= (it.rank || 0); }).forEach(function (it) {
        out.push({ group: g.group, label: it.label, icon: it.icon, hint: '页面', run: function () { go(it.route); } });
      });
    });
    out.push({ group: '操作', label: '刷新当前页', icon: 'refresh', hint: 'R', run: function () { refresh(); } });
    out.push({ group: '操作', label: '生成一次性密钥', icon: 'key', hint: '', run: function () { go('keys'); } });
    if (rank >= 2) out.push({ group: '操作', label: '发布公告', icon: 'message', hint: '运营', run: function () { go('admin/ops'); } });
    /* rank 1 目前不存在（只有 0/2/3），保留原判定以免将来加角色时行为变化。 */
    if (rank >= 1) out.push({ group: '操作', label: '新增用户', icon: 'plus', hint: '管理', run: function () { go('admin/users'); } });
    out.push({ group: '操作', label: '退出登录', icon: 'logout', hint: '', run: function () { logout(); } });
    return out;
  }

  function openPalette() {
    if (paletteOpen) return;
    paletteOpen = true;
    var all = paletteItems();
    var list = all;
    var sel = 0;

    var mask = document.createElement('div');
    mask.className = 'mask palette-mask';
    mask.innerHTML =
      '<div class="palette" role="dialog" aria-modal="true">' +
        '<div class="palette-input">' + icon('search', 15) +
          '<input id="palQ" placeholder="搜索页面或操作…" autocomplete="off" spellcheck="false">' +
          '<kbd class="kbd">Esc</kbd></div>' +
        '<div class="palette-list" id="palList"></div>' +
        '<div class="palette-foot"><span><kbd class="kbd">↑</kbd> <kbd class="kbd">↓</kbd> 选择</span>' +
          '<span><kbd class="kbd">Enter</kbd> 打开</span><span class="sp"></span>' +
          '<span>KunClient 控制台</span></div>' +
      '</div>';
    document.body.appendChild(mask);
    document.body.style.overflow = 'hidden';

    var input = mask.querySelector('#palQ');
    var listEl = mask.querySelector('#palList');

    function close() {
      paletteOpen = false;
      mask.remove();
      document.body.style.overflow = '';
      document.removeEventListener('keydown', onKey, true);
    }

    function draw() {
      var lastGroup = '';
      listEl.innerHTML = list.length ? list.map(function (it, i) {
        var head = it.group !== lastGroup ? '<div class="palette-group">' + esc(it.group) + '</div>' : '';
        lastGroup = it.group;
        return head + '<button class="palette-item ' + (i === sel ? 'sel' : '') + '" data-i="' + i + '">' +
          icon(it.icon || 'dot', 15) + '<span>' + esc(it.label) + '</span>' +
          (it.hint ? '<span class="hint">' + esc(it.hint) + '</span>' : '') + '</button>';
      }).join('') : '<div class="empty">没有匹配的页面或操作</div>';
      var cur = listEl.querySelector('.palette-item.sel');
      if (cur && cur.scrollIntoView) cur.scrollIntoView({ block: 'nearest' });
    }

    function filter(q) {
      var s = String(q || '').trim().toLowerCase();
      list = s ? all.filter(function (it) {
        return (it.label + ' ' + it.group + ' ' + (it.hint || '')).toLowerCase().indexOf(s) >= 0;
      }) : all;
      sel = 0;
      draw();
    }

    function pick(i) {
      var it = list[i];
      if (!it) return;
      close();
      it.run();
    }

    function onKey(e) {
      if (e.key === 'Escape') { e.preventDefault(); close(); return; }
      if (e.key === 'ArrowDown') { e.preventDefault(); sel = Math.min(sel + 1, list.length - 1); draw(); return; }
      if (e.key === 'ArrowUp') { e.preventDefault(); sel = Math.max(sel - 1, 0); draw(); return; }
      if (e.key === 'Enter') { e.preventDefault(); pick(sel); }
    }

    input.addEventListener('input', function () { filter(input.value); });
    listEl.addEventListener('click', function (e) {
      var b = e.target.closest('[data-i]');
      if (b) pick(Number(b.dataset.i));
    });
    mask.addEventListener('mousedown', function (e) { if (e.target === mask) close(); });
    document.addEventListener('keydown', onKey, true);
    draw();
    setTimeout(function () { input.focus(); }, 20);
  }

  /* 外壳动作 */
  act('nav.go', function (b) { closeNavGroups(); go(b.dataset.route); });
  act('nav.group', function (b) {
    var group = b.closest('.tn-group');
    if (!group) return;
    var willOpen = !group.classList.contains('open');
    closeNavGroups(group);
    group.classList.toggle('open', willOpen);
    b.setAttribute('aria-expanded', willOpen ? 'true' : 'false');
  });
  act('shell.rail', function () { toggleRail(); });
  act('shell.logout', function () { logout(); });
  act('shell.usermenu', function (b) { openUserMenu(b); });
  act('palette.open', function () { openPalette(); });

  /* ══════════════════════════════════════════════════════════════════════════
     §7  登录 / 注册 / 找回 / 双重验证
     ══════════════════════════════════════════════════════════════════════════ */

  var tfaTicket = '';
  var onAuthed = null;

  function setMsg(msg, ok) {
    var b = document.getElementById('authMsg');
    if (!b) return;
    if (!msg) { b.className = 'form-error'; b.textContent = ''; return; }
    b.className = 'form-error on' + (ok ? ' ok' : '');
    b.textContent = msg;
  }

  /* ── 人机检测（2026-12-27）──────────────────────────────────────────────
     官网的登录 / 注册 / 发码 / 找回全部带人机验证：
       · 每个表单格子先取一道图题（/api/auth/captcha），答案只在服务端；
       · 发验证码成功后服务端会回一张短时 humanTicket；同一用途的后续提交
         （登录 / 注册 / 重置）自动改用它，界面上显示「已通过」，不用连做两张；
       · 任何提交失败都会作废当前题/票并立刻换新题，前端不缓存旧答案。 */
  var HUMAN_PANES = ['pwd', 'email', 'reg', 'forgot'];
  var HUMAN_PURPOSE = { pwd: 'login', email: 'login', reg: 'register', forgot: 'reset' };
  var HUMAN_SEND_PANE = { login: 'email', register: 'reg', reset: 'forgot' };
  var humanTickets = { login: '', register: '', reset: '' };
  var humanChallenges = { pwd: null, email: null, reg: null, forgot: null };
  var humanSeq = { pwd: 0, email: 0, reg: 0, forgot: 0 };

  function captchaHtml(mode) {
    var inputId = 'cap-' + mode;
    return '<div class="captcha" data-captcha="' + mode + '">' +
      '<div class="captcha-hd"><span class="captcha-label">人机验证</span>' +
        '<span class="captcha-tip" data-captcha-tip aria-live="polite">正在加载题目…</span></div>' +
      '<div class="captcha-row" data-captcha-row>' +
        '<button type="button" class="captcha-img" data-act="auth.captchaRefresh" disabled title="看不清？点击换一张" aria-label="换一张人机验证图片">' +
          '<img data-captcha-img alt="人机验证图片：请输入图中的字符" hidden>' +
          '<span class="captcha-loading" data-captcha-loading>加载中…</span>' +
        '</button>' +
        '<div class="captcha-ctl">' +
          '<input class="input" id="' + inputId + '" data-captcha-input maxlength="5" placeholder="输入图中字符" ' +
            'autocomplete="off" autocapitalize="characters" spellcheck="false" aria-label="人机验证码">' +
          '<button type="button" class="captcha-refresh" data-act="auth.captchaRefresh">看不清？换一张</button>' +
        '</div>' +
      '</div>' +
      '<div class="captcha-ok" data-captcha-ok hidden>已通过人机验证，本次操作无需重复输入</div>' +
    '</div>';
  }

  function initCaptcha() {
    for (var i = 0; i < HUMAN_PANES.length; i++) {
      var mode = HUMAN_PANES[i];
      var slot = document.querySelector('[data-captcha-slot="' + mode + '"]');
      if (slot) slot.innerHTML = captchaHtml(mode);
    }
  }

  function captchaNodes(mode) {
    var root = document.querySelector('[data-captcha-slot="' + mode + '"] .captcha');
    if (!root) return null;
    return {
      root: root,
      row: root.querySelector('[data-captcha-row]'),
      ok: root.querySelector('[data-captcha-ok]'),
      tip: root.querySelector('[data-captcha-tip]'),
      imgBtn: root.querySelector('.captcha-img'),
      img: root.querySelector('[data-captcha-img]'),
      loading: root.querySelector('[data-captcha-loading]'),
      input: root.querySelector('[data-captcha-input]'),
      refresh: root.querySelector('.captcha-refresh')
    };
  }

  function renderCaptchaState(mode) {
    var nodes = captchaNodes(mode);
    if (!nodes) return;
    var purpose = HUMAN_PURPOSE[mode];
    var ch = humanChallenges[mode];
    if (humanTickets[purpose]) {
      nodes.root.classList.add('is-passed');
      nodes.row.hidden = true;
      nodes.ok.hidden = false;
      nodes.tip.textContent = '验证已通过';
      nodes.input.disabled = true;
      return;
    }
    if (ch && ch.unsupported) {
      /* 后端没有 /api/auth/captcha（其他部署形态）：前端放行；
         服务端若有闸门仍会拒绝未验证的提交，不会因此绕过。 */
      nodes.root.classList.remove('is-passed');
      nodes.row.hidden = true;
      nodes.ok.hidden = true;
      nodes.tip.textContent = '人机验证服务不可用，可直接继续';
      nodes.input.disabled = true;
      return;
    }
    nodes.root.classList.remove('is-passed');
    nodes.row.hidden = false;
    nodes.ok.hidden = true;
    nodes.input.disabled = false;
    if (!ch || ch.loading || ch.error) {
      nodes.img.hidden = true;
      nodes.loading.hidden = false;
      nodes.loading.textContent = ch && ch.error ? '加载失败，点此重试' : '加载中…';
      nodes.imgBtn.disabled = !ch || !!ch.loading;
      nodes.refresh.disabled = nodes.imgBtn.disabled;
      nodes.tip.textContent = ch && ch.error ? '题目加载失败' : '正在加载题目…';
      nodes.imgBtn.title = ch && ch.error ? '点击重新加载人机验证' : '看不清？点击换一张';
      return;
    }
    nodes.img.hidden = false;
    nodes.loading.hidden = true;
    if (nodes.img.getAttribute('src') !== ch.image) nodes.img.src = ch.image;
    nodes.imgBtn.disabled = false;
    nodes.refresh.disabled = false;
    nodes.imgBtn.title = '看不清？点击换一张';
    nodes.tip.textContent = '请输入图中字符';
  }

  function loadCaptcha(mode) {
    var purpose = HUMAN_PURPOSE[mode];
    if (!purpose) return;
    if (humanTickets[purpose]) { renderCaptchaState(mode); return; }
    var seq = ++humanSeq[mode];
    humanChallenges[mode] = { loading: true };
    var input = document.querySelector('[data-captcha-slot="' + mode + '"] [data-captcha-input]');
    if (input) input.value = '';
    renderCaptchaState(mode);
    fetch('/api/auth/captcha?purpose=' + encodeURIComponent(purpose) + '&_=' + Date.now(), { cache: 'no-store' }).then(function (res) {
      /* 404/501 = 端点不存在（部署形态不同）：标记 unsupported 前端放行；其余一律可重试。 */
      if (res.status === 404 || res.status === 501) return { unsupported: true };
      return res.json().catch(function () { return null; });
    }).then(function (j) {
      if (seq !== humanSeq[mode]) return;
      if (j && j.unsupported) {
        humanChallenges[mode] = { unsupported: true };
        renderCaptchaState(mode);
        return;
      }
      if (!j || !j.success || !j.data || !j.data.id || !j.data.image) {
        humanChallenges[mode] = { error: true };
        renderCaptchaState(mode);
        return;
      }
      humanChallenges[mode] = { id: j.data.id, image: j.data.image, expiresIn: j.data.expiresIn };
      renderCaptchaState(mode);
    }, function () {
      if (seq !== humanSeq[mode]) return;
      humanChallenges[mode] = { error: true };
      renderCaptchaState(mode);
    });
  }

  /** 发码成功后拿到 humanTicket：同用途的登录 / 注册 / 找回表单直接显示「已通过」。 */
  function setHumanTicket(purpose, token) {
    if (!Object.prototype.hasOwnProperty.call(humanTickets, purpose)) return;
    humanTickets[purpose] = token || '';
    for (var i = 0; i < HUMAN_PANES.length; i++) {
      var mode = HUMAN_PANES[i];
      if (HUMAN_PURPOSE[mode] !== purpose) continue;
      humanSeq[mode]++;
      humanChallenges[mode] = null;
      renderCaptchaState(mode);
    }
  }

  function clearHumanTicket(purpose) {
    if (Object.prototype.hasOwnProperty.call(humanTickets, purpose)) humanTickets[purpose] = '';
    for (var i = 0; i < HUMAN_PANES.length; i++) {
      var mode = HUMAN_PANES[i];
      if (HUMAN_PURPOSE[mode] !== purpose) continue;
      humanSeq[mode]++;
      humanChallenges[mode] = null;
    }
  }

  /** 某次提交失败：服务端已消费掉本次题 / 票，清空并用同一表单重新取题。 */
  function humanAfterFailure(mode) {
    var purpose = HUMAN_PURPOSE[mode];
    if (!purpose) return;
    clearHumanTicket(purpose);
    var input = document.querySelector('[data-captcha-slot="' + mode + '"] [data-captcha-input]');
    if (input) input.value = '';
    loadCaptcha(mode);
  }

  function humanReady(mode) {
    var purpose = HUMAN_PURPOSE[mode];
    if (!purpose) return true;
    if (humanTickets[purpose]) return true;
    var nodes = captchaNodes(mode);
    var ch = humanChallenges[mode];
    if (ch && ch.unsupported) return true;
    if (!ch || ch.loading || !ch.id) {
      setMsg('人机验证加载中，请稍候');
      return false;
    }
    if (ch.error) {
      setMsg('人机验证加载失败，请点击图片重试');
      return false;
    }
    var answer = nodes && nodes.input ? nodes.input.value.trim() : '';
    if (!answer) {
      setMsg('请先完成人机验证，输入图中的字符');
      if (nodes && nodes.input) nodes.input.focus();
      return false;
    }
    if (answer.length !== 5) {
      setMsg('请输入图中 5 位字符');
      if (nodes && nodes.input) nodes.input.focus();
      return false;
    }
    return true;
  }

  function humanPayload(mode, payload) {
    var purpose = HUMAN_PURPOSE[mode];
    var body = payload || {};
    if (humanTickets[purpose]) {
      body.humanTicket = humanTickets[purpose];
      return body;
    }
    var ch = humanChallenges[mode];
    if (ch && ch.unsupported) return body;
    var nodes = captchaNodes(mode);
    body.captchaId = ch ? ch.id : '';
    body.captchaAnswer = nodes && nodes.input ? nodes.input.value.trim() : '';
    return body;
  }

  var AUTH_HEAD = {
    pwd: ['登录控制台', '使用 KunClient 账号继续'],
    email: ['邮箱登录', '用绑定邮箱收到的验证码登录'],
    reg: ['创建账户', '注册后可在客户端与控制台使用同一账号'],
    forgot: ['找回密码', '验证注册邮箱后设置新密码'],
    '2fa': ['双重验证', '再输入一次邮箱验证码']
  };

  /* 五种模式共用一张卡：pwd / email / reg 是顶部三个 tab；
     forgot / 2fa 是从密码页进去的二级页，进去时把 tab 条收起来。 */
  function switchMode(mode) {
    var chips = document.querySelectorAll('#authTabs .chip');
    for (var i = 0; i < chips.length; i++) {
      chips[i].classList.toggle('on', chips[i].dataset.mode === mode);
    }
    var tabs = document.getElementById('authTabs');
    if (tabs) tabs.parentElement.style.display = (mode === 'forgot' || mode === '2fa') ? 'none' : '';
    var h = AUTH_HEAD[mode];
    if (h) {
      var t = document.getElementById('authTitle');
      var s = document.getElementById('authSub');
      if (t) t.textContent = h[0];
      if (s) s.textContent = h[1];
    }
    var panes = document.querySelectorAll('[data-pane]');
    for (var j = 0; j < panes.length; j++) {
      panes[j].hidden = panes[j].dataset.pane !== mode;
    }
    if (HUMAN_PURPOSE[mode]) loadCaptcha(mode);
    setMsg('');
    var first = document.querySelector('[data-pane="' + mode + '"] input');
    if (first) setTimeout(function () { first.focus(); }, 30);
  }

  function finishLogin(j) {
    saveSession(j.data);
    setMsg('登录成功，正在进入…', true);
    setTimeout(function () { if (onAuthed) onAuthed(); }, 220);
  }

  function val(id) {
    var n = document.getElementById(id);
    return n ? n.value : '';
  }

  /* ── 密码登录 ─────────────────────────────────────────────────────────── */
  function doLogin() {
    var u = val('lUser').trim();
    var p = val('lPass');
    if (!u || !p) { setMsg('请输入用户名和密码'); return; }
    if (!humanReady('pwd')) return;
    var btn = document.getElementById('lBtn');
    busy(btn, true, '登录中…');
    return api('/login', 'POST', humanPayload('pwd', { username: u, password: p, app: 'console' })).then(function (j) {
      finishLogin(j);
    }, function (e) {
      /* 服务端只要人机闸门放行过一次就会消费题 / 票：任何失败（含进入 2FA）后都换新题。 */
      humanAfterFailure('pwd');
      if (e.code === '2FA_REQUIRED' && e.data && e.data.ticket) {
        enter2FA(e.data.ticket, e.data.maskedEmail);
      } else {
        setMsg(e.message);
      }
    }).then(function () {
      busy(btn, false, '登录');
    });
  }

  /* ── 双重验证第二步 ───────────────────────────────────────────────────── */
  function enter2FA(ticket, masked) {
    tfaTicket = ticket || '';
    switchMode('2fa');
    var tip = document.getElementById('tTip');
    if (tip) {
      tip.textContent = (masked ? '验证码已发送至 ' + masked + '，' : '验证码已发送至你的绑定邮箱，') +
        '10 分钟内有效。请勿把验证码告诉任何人。';
    }
    var code = document.getElementById('tCode');
    if (code) code.value = '';
    countdown(document.getElementById('tSend'), '重新发送');
    if (code) code.focus();
  }

  function back2FA() {
    tfaTicket = '';
    switchMode('pwd');
    var p = document.getElementById('lPass');
    if (p) p.focus();
  }

  function resend2FA() {
    if (!tfaTicket) { back2FA(); return; }
    var btn = document.getElementById('tSend');
    busy(btn, true, '发送中…');
    return api('/auth/2fa/resend', 'POST', { ticket: tfaTicket }).then(function (j) {
      setMsg(j.message || '验证码已发送', true);
      countdown(btn, '重新发送');
    }, function (e) {
      if (e.code === '2FA_TICKET_INVALID' || e.code === '2FA_CHANGED') back2FA();
      setMsg(e.message);
      busy(btn, false, '重新发送');
    });
  }

  function verify2FA() {
    var c = val('tCode').trim();
    if (!c) { setMsg('请输入邮箱收到的验证码'); return; }
    if (!tfaTicket) { back2FA(); return; }
    var btn = document.getElementById('tBtn');
    busy(btn, true, '验证中…');
    return api('/auth/2fa/verify', 'POST', { ticket: tfaTicket, code: c }).then(function (j) {
      finishLogin(j);
    }, function (e) {
      if (e.code === '2FA_TICKET_INVALID' || e.code === '2FA_CHANGED') back2FA();
      setMsg(e.message);
    }).then(function () {
      busy(btn, false, '验证并登录');
    });
  }

  /* ── 邮箱验证码 ───────────────────────────────────────────────────────── */
  var CODE_EMAIL = { login: 'lEmail', register: 'rEmail', reset: 'fEmail' };
  var CODE_BTN = { login: 'eSend', register: 'rSend', reset: 'fSend' };

  function sendCode(kind) {
    var em = val(CODE_EMAIL[kind]).trim();
    if (!em) { setMsg('请先填写邮箱'); return; }
    var pane = HUMAN_SEND_PANE[kind] || 'reg';
    if (!humanReady(pane)) return;
    var btn = document.getElementById(CODE_BTN[kind]);
    busy(btn, true, '发送中…');
    return api('/auth/send-code', 'POST', humanPayload(pane, { email: em, type: kind })).then(function (j) {
      /* 发码成功 = 服务端确认了这次人机验证：签发短时票据给随后的登录 / 注册 / 重置。 */
      setHumanTicket(kind, j.data && j.data.humanTicket);
      setMsg(j.message || '验证码已发送', true);
      countdown(btn, '发送验证码');
    }, function (e) {
      setMsg(e.message);
      humanAfterFailure(pane);
      busy(btn, false, '发送验证码');
    });
  }

  function emailLogin() {
    var em = val('lEmail').trim();
    var c = val('lCode').trim();
    if (!em || !c) { setMsg('请输入邮箱和验证码'); return; }
    if (!humanReady('email')) return;
    var btn = document.getElementById('eBtn');
    busy(btn, true, '登录中…');
    return api('/auth/code-login', 'POST', humanPayload('email', { email: em, code: c, app: 'console' })).then(function (j) {
      finishLogin(j);
    }, function (e) {
      setMsg(e.message);
      humanAfterFailure('email');
    }).then(function () {
      busy(btn, false, '邮箱登录');
    });
  }

  /* ── 注册（双勾选）────────────────────────────────────────────────────── */
  function doRegister() {
    var u = val('rUser').trim();
    var p = val('rPass');
    var p2 = val('rPass2');
    var em = val('rEmail').trim();
    var c = val('rCode').trim();

    if (!u || !p) { setMsg('请输入用户名和密码'); return; }
    var ue = usernameErr(u);
    if (ue) { setMsg(ue); return; }
    if (p !== p2) { setMsg('两次密码不一致'); return; }
    if (!em) { setMsg('请输入邮箱（用于找回密码与登录提醒）'); return; }
    if (!c) { setMsg('请输入邮箱验证码'); return; }
    var agree = document.getElementById('rAgree');
    if (!agree || !agree.checked) {
      setMsg('请先阅读并同意《用户协议》《隐私政策》《免责声明》');
      return;
    }
    /* PIPL 第 39 条：个人信息出境的同意必须「单独」取得 —— 不能和上面的条款合成一个勾选，
       服务端也会独立校验（前端可以绕过，crossBorderConsent 同样服务端兜底）。 */
    var cross = document.getElementById('rCross');
    if (!cross || !cross.checked) {
      setMsg('请单独同意个人信息出境后再注册');
      return;
    }
    if (!humanReady('reg')) return;

    var btn = document.getElementById('rBtn');
    busy(btn, true, '注册中…');
    return api('/auth/code-register', 'POST', humanPayload('reg', {
      username: u, password: p, email: em, code: c,
      agree: true, legalVersion: LEGAL_VERSION, crossBorderConsent: true
    })).then(function (j) {
      /* 服务端注册成功即签发 token，必须存下来 —— 丢掉的话接下来的 /profile 会 401。 */
      finishLogin(j);
    }, function (e) {
      setMsg(e.message);
      humanAfterFailure('reg');
    }).then(function () {
      busy(btn, false, '创建账户');
    });
  }

  /* ── 找回密码 ─────────────────────────────────────────────────────────── */
  function resetPassword() {
    var em = val('fEmail').trim();
    var c = val('fCode').trim();
    var p = val('fPass');
    var p2 = val('fPass2');
    if (!em || !c) { setMsg('请输入邮箱和验证码'); return; }
    if (!p) { setMsg('请输入新密码'); return; }
    if (p.length < 6) { setMsg('密码至少 6 个字符'); return; }
    if (p !== p2) { setMsg('两次输入的密码不一致'); return; }
    if (!humanReady('forgot')) return;

    var btn = document.getElementById('fBtn');
    busy(btn, true, '提交中…');
    return api('/auth/reset-password', 'POST', humanPayload('forgot', { email: em, code: c, newPassword: p })).then(function (j) {
      ['fCode', 'fPass', 'fPass2'].forEach(function (id) {
        var n = document.getElementById(id);
        if (n) n.value = '';
      });
      clearHumanTicket('reset');
      setMsg(j.message || '密码已重置，请用新密码登录', true);
      setTimeout(function () { switchMode('pwd'); }, 1200);
    }, function (e) {
      setMsg(e.message);
      humanAfterFailure('forgot');
    }).then(function () {
      busy(btn, false, '重置密码');
    });
  }

  /* ── 页脚版本 + 时钟（与客户端登录窗同一格式）──────────────────────────── */
  var appVersion = '';
  var clockTimer = null;

  function clockText() {
    var d = new Date();
    var p2 = function (n) { return String(n).padStart(2, '0'); };
    return 'Ver:' + (appVersion || '-') + ' · by 小坤ovo · ' +
      p2(d.getHours()) + ':' + p2(d.getMinutes()) + ':' + p2(d.getSeconds());
  }

  function tickClock() {
    var txt = clockText();
    var loginNode = document.getElementById('loginVer');
    var appNode = document.getElementById('appVer');
    if (loginNode) loginNode.textContent = txt;
    if (appNode) appNode.textContent = txt;
  }

  function initFooter() {
    tickClock();
    publicJson('/api/app/version').then(function (j) {
      if (j && j.success && j.data) appVersion = j.data.version || '';
      tickClock();
    });
    clearInterval(clockTimer);
    clockTimer = setInterval(tickClock, 1000);
  }

  /** 退出 / 登录过期后重置表单：密码框清空、回到密码页、清掉上一次的报错。 */
  function resetAuth() {
    tfaTicket = '';
    /* 人机验证状态一并清空：退出后回到登录页要重新取题。 */
    humanTickets.login = '';
    humanTickets.register = '';
    humanTickets.reset = '';
    for (var hi = 0; hi < HUMAN_PANES.length; hi++) {
      var hmode = HUMAN_PANES[hi];
      humanSeq[hmode]++;
      humanChallenges[hmode] = null;
      var hinput = document.querySelector('[data-captcha-slot="' + hmode + '"] [data-captcha-input]');
      if (hinput) hinput.value = '';
    }
    ['lPass', 'lCode', 'rPass', 'rPass2', 'rCode', 'fCode', 'fPass', 'fPass2', 'tCode'].forEach(function (id) {
      var n = document.getElementById(id);
      if (n) n.value = '';
    });
    var agree = document.getElementById('rAgree');
    if (agree) agree.checked = false;
    var cross = document.getElementById('rCross');
    if (cross) cross.checked = false;
    switchMode('pwd');
    setMsg('');
    var lu = document.getElementById('lUser');
    if (lu && state.me) lu.value = state.me.username;
  }

  function initAuth() {
    /* 注入四个人机验证格子；首个题目在 showLoginView → resetAuth → switchMode('pwd') 时取。 */
    initCaptcha();
    /* 回车提交：只在登录页、且当前可见的那个 pane 上生效。 */
    document.addEventListener('keydown', function (e) {
      if (e.key !== 'Enter') return;
      var login = document.getElementById('loginView');
      if (!login || login.hidden) return;
      if (e.target && e.target.tagName === 'TEXTAREA') return;
      var pane = document.querySelector('[data-pane]:not([hidden])');
      if (!pane) return;
      var mode = pane.dataset.pane;
      if (mode === 'pwd') doLogin();
      else if (mode === 'email') emailLogin();
      else if (mode === 'reg') doRegister();
      else if (mode === 'forgot') resetPassword();
      else if (mode === '2fa') verify2FA();
    });
  }

  act('auth.mode', function (b) { switchMode(b.dataset.mode); });
  act('auth.login', function () { doLogin(); });
  act('auth.emailLogin', function () { emailLogin(); });
  act('auth.register', function () { doRegister(); });
  act('auth.reset', function () { resetPassword(); });
  act('auth.sendCode', function (b) { sendCode(b.dataset.kind); });
  act('auth.captchaRefresh', function (b) {
    /* 图片与「换一张」都带 data-act；题目按格子（data-captcha=mode）区分。 */
    var root = b && b.closest ? b.closest('.captcha') : null;
    var mode = root ? root.getAttribute('data-captcha') : '';
    if (!mode || HUMAN_PURPOSE[mode] == null) return;
    if (humanTickets[HUMAN_PURPOSE[mode]]) return;
    loadCaptcha(mode);
  });
  act('auth.resend2fa', function () { resend2FA(); });
  act('auth.verify2fa', function () { verify2FA(); });
  act('auth.back2fa', function () { back2FA(); });

  /* ══════════════════════════════════════════════════════════════════════════
     §8  视图 · 概览
     ══════════════════════════════════════════════════════════════════════════ */

  var annText = '';

  function loadAnnouncement() {
    var box = document.getElementById('annBar');
    if (!box) return;
    api('/announcement').then(function (j) {
      var txt = String((j.data && j.data.content) || '').trim();
      annText = txt;
      if (!txt) { box.innerHTML = ''; return; }
      if (readLS('annDismissed') === txt) { box.innerHTML = ''; return; }
      box.innerHTML = '<div class="callout" style="margin-bottom:16px">' +
        '<span style="flex:0 0 auto">' + icon('zap', 15) + '</span>' +
        '<div style="flex:1;min-width:0"><b>公告</b>' +
        '<div style="white-space:pre-wrap;margin-top:3px">' + esc(txt) + '</div></div>' +
        '<button class="btn sm ghost" data-act="ov.dismissAnn">知道了</button></div>';
    }, function () {
      box.innerHTML = '';
    });
  }

  function loadDownload() {
    var box = document.getElementById('dlCard');
    if (!box) return;
    publicJson('/api/site/info').then(function (site) {
      /* 内测阶段 / 官网下载关闭：整张卡收起，连版本号一起 —— 不留半个空壳。 */
      if (site && site.success && site.data && site.data.downloadEnabled === false) {
        box.hidden = true;
        return null;
      }
      return publicJson('/api/app/version');
    }).then(function (j) {
      if (j === null) return;
      if (!j || !j.success || !j.data) { box.hidden = true; return; }
      var d = j.data;
      var meta = [d.sizeText, d.buildDate ? '发布于 ' + d.buildDate : ''].filter(Boolean).join(' · ') ||
        '发布时间以服务器为准';
      /* 版本号来自更新接口，各下载渠道的版本以实际发布为准。 */
      box.hidden = false;
      box.innerHTML = card({
        title: '下载客户端',
        desc: '可在官网下载页查看发布渠道，也可直接前往官方 QQ 群。',
        body:
          '<div class="row" style="align-items:flex-start;gap:14px">' +
            '<div style="flex:1;min-width:150px">' +
              '<div style="font:650 17px/1.2 var(--mono)">v' + esc(d.version || '-') + '</div>' +
              '<div class="hint" style="margin-top:5px">' + esc(meta) + '</div>' +
            '</div>' +
            '<a class="btn acid" href="' + QQ_GROUP_URL + '" target="_blank" rel="noopener">' +
              icon('external', 13) + '加入 QQ 群获取</a>' +
          '</div>' +
          (d.changelog
            ? '<details style="margin-top:12px"><summary class="small muted" style="cursor:pointer">更新说明</summary>' +
              '<pre class="code-block" style="margin-top:8px">' + esc(d.changelog) + '</pre></details>'
            : '')
      });
    }).catch(function () { box.hidden = true; });
  }

  function loadOverviewData() {
    var statBox = document.getElementById('ovStats');
    var logBox = document.getElementById('ovLogs');
    if (!statBox || !logBox) return;
    Promise.all([
      api('/profile'),
      api('/user/keys'),
      api('/usage/logs?limit=8')
    ]).then(function (r) {
      var p = r[0], k = r[1], l = r[2];
      setMe(p.data);
      var u = p.data || {};
      var keys = k.data || [];
      var active = keys.filter(function (x) { return x.status === 'active'; }).length;

      /* 订阅/会员相关读数已随订阅体系移除（2026-12-05）：免费版下没有订阅状态可展示。 */
      statBox.innerHTML = [
        statCell('用户 ID', '#' + (u.id || '-'), { cls: 'mono' }),
        statCell('角色', ROLE_LABEL[u.role] || '普通用户', { cls: 'sm' }),
        statCell('密钥总数', keys.length),
        statCell('有效密钥', active, { cls: active ? 'ok' : '' }),
        statCell('注册时间', fmtDate(u.created_at), { cls: 'sm' })
      ].join('');

      var sig = document.getElementById('sigInput');
      if (sig && document.activeElement !== sig) sig.value = u.signature || '';

      /* /usage/logs 返回的是 { logs, total }，不是数组 —— 必须显式取 .logs。 */
      var logs = (l.data && l.data.logs) || [];
      logBox.innerHTML = logs.length
        ? '<div class="tbl-wrap"><table class="tbl compact"><thead><tr>' +
            '<th style="width:140px">时间</th><th style="width:170px">功能</th><th>详情</th></tr></thead><tbody>' +
            logs.map(function (x) {
              return '<tr>' +
                '<td class="mono nowrap">' + esc(fmtDate(x.created_at)) + '</td>' +
                '<td class="mono">' + esc(x.feature || '—') + '</td>' +
                '<td class="dim break">' + esc(x.detail || '—') + '</td>' +
                '</tr>';
            }).join('') +
          '</tbody></table></div>'
        : empty('暂无使用记录', '客户端执行刷写、备份等操作后，这里会出现流水。', 'activity');
    }).catch(function (e) {
      logBox.innerHTML = empty('加载失败', e.message, 'alert');
      toast(e.message, 'err');
    });
  }

  function overviewRender() {
    el.inner.innerHTML =
      pageHead({
        title: '概览',
        sub: '账号、密钥与最近使用记录一屏看完。',
        actions: '<button class="btn sm ghost" data-act="ov.refresh">' + icon('refresh', 13) + '刷新</button>'
      }) +
      '<div id="annBar"></div>' +
      '<div class="stats" id="ovStats">' +
        statCell('用户 ID', '…') + statCell('角色', '…') + statCell('密钥总数', '…') +
        statCell('有效密钥', '…') + statCell('注册时间', '…') +
      '</div>' +
      '<div class="split mt-16">' +
        '<div>' + card({
          title: '最近使用记录',
          desc: '最近 8 条',
          flush: true,
          actions: badge('LIVE', 'ok'),
          body: '<div id="ovLogs">' + empty('加载中…') + '</div>'
        }) + '</div>' +
        '<div>' +
          '<div id="dlCard" hidden></div>' +
          card({
            title: '个性签名',
            desc: '展示在控制台与客户端账号信息里，最多 100 字。',
            body:
              '<div class="row nowrap" style="align-items:flex-start">' +
                '<input class="input" id="sigInput" maxlength="100" placeholder="写点什么介绍自己…">' +
                '<button class="btn" data-act="ov.saveSig" style="flex:0 0 auto">保存</button>' +
              '</div>'
          }) +
        '</div>' +
      '</div>';

    loadAnnouncement();
    loadDownload();
    loadOverviewData();
  }

  act('ov.refresh', function () { loadAnnouncement(); loadDownload(); loadOverviewData(); });
  act('ov.dismissAnn', function () {
    var box = document.getElementById('annBar');
    writeLS('annDismissed', annText);
    if (box) box.innerHTML = '';
  });
  act('ov.saveSig', function (btn) {
    var input = document.getElementById('sigInput');
    var v = input ? input.value.trim() : '';
    if (v.length > 100) { toast('签名最多 100 字', 'err'); return; }
    busy(btn, true, '保存中…');
    return api('/user/signature', 'PUT', { signature: v }).then(function () {
      if (state.me) state.me.signature = v;
      toast('签名已保存', 'ok');
    }, function (e) {
      toast(e.message, 'err');
    }).then(function () {
      busy(btn, false, '保存');
    });
  });

  /* ══════════════════════════════════════════════════════════════════════════
     §9  视图 · 通用工具（用户页）
     ══════════════════════════════════════════════════════════════════════════ */

  /* 容错读取：服务端 camelCase / 数据库 snake_case 都能吃 */
  function pick(o, keys, dft) {
    for (var i = 0; i < keys.length; i++) {
      var k = keys[i];
      if (o && o[k] !== undefined && o[k] !== null && o[k] !== '') return o[k];
    }
    return dft;
  }

  function asList(v) {
    if (Array.isArray(v)) return v;
    if (v && Array.isArray(v.items)) return v.items;
    if (v && Array.isArray(v.rows)) return v.rows;
    if (v && Array.isArray(v.list)) return v.list;
    if (v && Array.isArray(v.orders)) return v.orders;
    if (v && Array.isArray(v.codes)) return v.codes;
    return [];
  }

  /** 分 → ￥x（整数不带小数，其余保留两位）。 */
  function fmtCents(cents) {
    var n = Number(cents);
    if (!isFinite(n)) return '—';
    var yuan = n / 100;
    return '￥' + (Number.isInteger(yuan) ? String(yuan) : yuan.toFixed(2));
  }

  function yuanToCents(v) {
    var s = String(v == null ? '' : v).trim();
    if (!s) return null;
    var n = Number(s);
    if (!isFinite(n) || n < 0) return null;
    return Math.round(n * 100);
  }

  function planUnit(days) { return days === 365 ? '年' : (days === 30 ? '月' : (days ? days + ' 天' : '')); }
  function planPriceField(p) { return pick(p, ['priceCents', 'price_cents', 'amountCents', 'amount_cents', 'price'], 0); }
  function planCodeOf(p) { return String(pick(p, ['code', 'planCode', 'plan_code'], '')); }
  function planNameOf(p) { return String(pick(p, ['name', 'planName', 'plan_name'], planCodeOf(p) || '—')); }
  function planDaysOf(p) { return Number(pick(p, ['durationDays', 'duration_days', 'days'], 0)); }

  var ORDER_STATUS = {
    pending: ['待支付', 'warn'],
    paid: ['已支付', 'ok'],
    closed: ['已关闭', ''],
    refunded: ['已退款', 'bad']
  };
  var CODE_STATUS = {
    active: ['未使用', 'ok'],
    used: ['已使用', ''],
    disabled: ['已停用', 'bad']
  };


  /* ══════════════════════════════════════════════════════════════════════════
     §10  视图 · 密钥
     ══════════════════════════════════════════════════════════════════════════ */

  function renderNewKey() {
    var box = document.getElementById('newKeyBox');
    if (!box) return;
    if (!state.newKey) { box.innerHTML = ''; box.hidden = true; return; }
    box.hidden = false;
    box.innerHTML = '<div class="callout" style="margin-bottom:16px">' +
      '<span style="flex:0 0 auto">' + icon('key', 15) + '</span>' +
      '<div style="flex:1;min-width:0"><b>刚生成的密钥</b>' +
        '<div class="mono" style="margin-top:3px;word-break:break-all;user-select:all">' +
          esc(state.newKey) + '</div>' +
        '<div class="hint" style="margin-top:4px">到客户端「密钥登录」使用；登录成功后立即失效，不能重复使用。</div>' +
      '</div>' +
      '<button class="btn sm" data-act="keys.copy" data-code="' + esc(state.newKey) + '">复制</button></div>';
  }

  function keyRows(list) {
    return list.map(function (k) {
      var active = k.status === 'active';
      return '<tr>' +
        '<td style="width:36px"><input type="checkbox" class="k-chk" data-id="' + Number(k.id) + '" aria-label="选择密钥"></td>' +
        '<td class="mono break">' + esc(k.key_code) + '</td>' +
        '<td>' + (active
          ? '<span class="badge ok"><span class="dot"></span>有效</span>'
          : '<span class="badge"><span class="dot"></span>已停用</span>') + '</td>' +
        '<td class="muted nowrap">' + esc(fmtDate(k.created_at)) + '</td>' +
        '<td class="muted nowrap">' + esc(k.expires_at ? fmtDate(k.expires_at) : '永久') + '</td>' +
        '<td><div class="cell-actions">' +
          '<button class="btn sm ghost" data-act="keys.copy" data-code="' + esc(k.key_code) + '">复制</button>' +
          '<button class="btn sm ' + (active ? 'danger' : '') + '" data-act="keys.toggle" data-id="' +
            Number(k.id) + '" data-status="' + (active ? 'disabled' : 'active') + '">' +
            (active ? '停用' : '启用') + '</button>' +
          '<button class="btn sm danger" data-act="keys.del" data-id="' + Number(k.id) + '">删除</button>' +
        '</div></td>' +
      '</tr>';
    }).join('');
  }

  function loadKeys() {
    var box = document.getElementById('keyList');
    if (!box) return;
    box.innerHTML = loading();
    return api('/user/keys').then(function (j) {
      state.keys = j.data || [];
      var list = state.keys;
      box.innerHTML = list.length
        ? '<div class="tbl-wrap"><table class="tbl"><thead><tr>' +
            '<th style="width:36px"><input type="checkbox" id="chkAll" data-change="keys.checkAll" aria-label="全选"></th>' +
            '<th>密钥</th><th style="width:110px">状态</th><th style="width:150px">创建时间</th>' +
            '<th style="width:150px">过期时间</th><th style="width:220px"></th></tr></thead>' +
            '<tbody>' + keyRows(list) + '</tbody></table></div>'
        : empty('还没有密钥', '点右上角「生成密钥」创建一枚，用于客户端密钥登录。', 'key');
      var count = document.getElementById('keyCount');
      if (count) count.textContent = list.length ? '共 ' + list.length + ' 枚' : '';
    }, function (e) {
      box.innerHTML = empty('加载失败', e.message, 'alert');
      toast(e.message, 'err');
    });
  }

  function keysRender() {
    el.inner.innerHTML =
      pageHead({
        title: '我的密钥',
        sub: '密钥是<b>一次性凭证</b>：登录成功后立即失效，不能重复使用。只属于你自己的账号，可随时停用或删除。',
        actions:
          '<button class="btn sm ghost" data-act="keys.refresh">' + icon('refresh', 13) + '刷新</button>' +
          '<button class="btn sm solid" data-act="keys.gen">' + icon('plus', 13) + '生成密钥</button>'
      }) +
      '<div id="newKeyBox" hidden></div>' +
      card({
        title: '密钥列表',
        actions: '<span class="small muted" id="keyCount"></span>' +
          '<button class="btn sm danger" data-act="keys.batchDel">删除选中</button>',
        flush: true,
        body: '<div id="keyList">' + loading() + '</div>'
      });
    renderNewKey();
    loadKeys();
  }

  act('keys.refresh', function () { loadKeys(); });

  act('keys.gen', function (btn) {
    busy(btn, true, '生成中…');
    return api('/user/generate-key', 'POST', {}).then(function (j) {
      state.newKey = (j.data && j.data.key) || '';
      if (!state.newKey) throw new ApiError('服务端没有返回密钥');
      renderNewKey();
      toast('密钥已生成', 'ok');
      loadKeys();
    }, function (e) {
      toast(e.message, 'err');
    }).then(function () {
      busy(btn, false, '生成密钥');
    });
  });

  act('keys.copy', function (b) { copyText(b.dataset.code); });

  act('keys.toggle', function (b) {
    return api('/user/keys/' + b.dataset.id, 'PUT', { status: b.dataset.status }).then(function (j) {
      toast(j.message || '已更新', 'ok');
      loadKeys();
    }, function (e) { toast(e.message, 'err'); });
  });

  act('keys.del', function (b) {
    return confirmDialog({
      title: '删除密钥',
      message: '删除后不可恢复。如果这枚密钥还没用过，删除后也无法再用于登录。',
      okText: '删除',
      danger: true
    }).then(function (ok) {
      if (!ok) return;
      return api('/user/keys/' + b.dataset.id, 'DELETE').then(function (j) {
        toast(j.message || '已删除', 'ok');
        loadKeys();
      }, function (e) { toast(e.message, 'err'); });
    });
  });

  act('keys.checkAll', function (b) {
    var all = document.querySelectorAll('.k-chk');
    for (var i = 0; i < all.length; i++) all[i].checked = b.checked;
  });

  act('keys.batchDel', function () {
    var checked = document.querySelectorAll('.k-chk:checked');
    var ids = [];
    for (var i = 0; i < checked.length; i++) ids.push(parseInt(checked[i].dataset.id, 10));
    if (!ids.length) { toast('请先勾选要删除的密钥', 'err'); return; }
    return confirmDialog({
      title: '批量删除密钥',
      message: '确定删除选中的 ' + ids.length + ' 枚密钥？删除后不可恢复。',
      okText: '删除 ' + ids.length + ' 枚',
      danger: true
    }).then(function (ok) {
      if (!ok) return;
      return api('/user/keys/batch-delete', 'POST', { ids: ids }).then(function (j) {
        toast(j.message || '已删除', 'ok');
        loadKeys();
      }, function (e) { toast(e.message, 'err'); });
    });
  });

  /* ══════════════════════════════════════════════════════════════════════════
     §11  视图 · 反馈
     ══════════════════════════════════════════════════════════════════════════ */

  var FB_CAT = { bug: '问题反馈', suggestion: '功能建议', account: '账号问题', other: '其他' };
  var FB_STATUS = {
    open: ['待处理', ''],
    replied: ['已回复', 'info'],
    closed: ['已关闭', 'ok']
  };

  function loadMyFeedback() {
    var box = document.getElementById('fbMine');
    if (!box) return;
    box.innerHTML = loading();
    return api('/feedback/mine').then(function (j) {
      var list = j.data || [];
      box.innerHTML = list.length
        ? list.map(function (f) {
          var st = FB_STATUS[f.status] || [f.status, ''];
          return '<div class="item">' +
            '<div class="item-h"><b>#' + Number(f.id) + ' ' + esc(f.title) + '</b>' +
              '<span class="badge ' + st[1] + '">' + esc(st[0]) + '</span>' +
              '<span class="item-meta">' + esc(FB_CAT[f.category] || f.category) +
                '<span class="sep">·</span>' + esc(fmtDate(f.created_at)) + '</span>' +
            '</div>' +
            '<div class="item-b">' + esc(f.content) + '</div>' +
            (f.reply
              ? '<div class="item-reply"><span class="muted">管理员回复</span><br>' + esc(f.reply) + '</div>'
              : '') +
          '</div>';
        }).join('')
        : empty('还没有反馈记录', '提交后这里会显示处理进度与管理员的回复。', 'message');
    }, function (e) {
      box.innerHTML = empty('加载失败', e.message, 'alert');
    });
  }

  function submitFeedback(btn) {
    var catEl = document.getElementById('fbCat');
    var titleEl = document.getElementById('fbTitle');
    var contentEl = document.getElementById('fbContent');
    var contactEl = document.getElementById('fbContact');
    var category = catEl ? catEl.value : 'bug';
    var title = titleEl ? titleEl.value.trim() : '';
    var content = contentEl ? contentEl.value.trim() : '';
    var contact = contactEl ? contactEl.value.trim() : '';
    if (!title) { toast('请填写反馈标题', 'err'); return; }
    if (content.length < 5) { toast('请把问题描述得再详细一点（至少 5 个字）', 'err'); return; }
    busy(btn, true, '提交中…');
    return api('/feedback', 'POST', {
      category: category, title: title, content: content, contact: contact
    }).then(function (j) {
      toast(j.message || '已提交', 'ok');
      if (titleEl) titleEl.value = '';
      if (contentEl) contentEl.value = '';
      if (contactEl) contactEl.value = '';
      loadMyFeedback();
    }, function (e) {
      toast(e.message, 'err');
    }).then(function () {
      busy(btn, false, '发送给管理员');
    });
  }

  function feedbackRender() {
    el.inner.innerHTML =
      pageHead({
        title: '问题反馈',
        sub: '描述越具体，定位越快：现象、复现步骤、期望结果，能附版本号更好。',
        actions: '<button class="btn sm ghost" data-act="fb.reload">' + icon('refresh', 13) + '刷新记录</button>'
      }) +
      '<div class="split even">' +
        '<div>' + card({
          title: '提交反馈',
          desc: '提交后会发送到管理员邮箱，处理结果会回复在右侧列表里。',
          body:
            '<div class="field"><label for="fbCat">类型</label>' +
              '<select class="select" id="fbCat">' +
                '<option value="bug">问题反馈</option>' +
                '<option value="suggestion">功能建议</option>' +
                '<option value="account">账号问题</option>' +
                '<option value="other">其他</option>' +
              '</select></div>' +
            '<div class="field"><label for="fbTitle">标题 <span class="opt">最多 60 字</span></label>' +
              '<input class="input" id="fbTitle" maxlength="60" placeholder="一句话概括问题"></div>' +
            '<div class="field"><label for="fbContent">详细描述 <span class="opt">5 - 2000 字</span></label>' +
              '<textarea class="textarea" id="fbContent" maxlength="2000" ' +
                'placeholder="问题现象、复现步骤、期望结果…"></textarea></div>' +
            '<div class="field"><label for="fbContact">联系方式 <span class="opt">选填</span></label>' +
              '<input class="input" id="fbContact" maxlength="120" placeholder="QQ / 邮箱 / 微信"></div>' +
            '<div class="row"><button class="btn solid" data-act="fb.submit">发送给管理员</button>' +
              '<button class="btn ghost" data-act="fb.clear">清空</button></div>'
        }) + '</div>' +
        '<div>' + card({
          title: '我的反馈',
          desc: '按提交时间倒序，最多显示最近 100 条。',
          flush: true,
          body: '<div id="fbMine">' + loading() + '</div>'
        }) + '</div>' +
      '</div>';
    loadMyFeedback();
  }

  act('fb.reload', function () { loadMyFeedback(); });
  act('fb.submit', function (b) { submitFeedback(b); });
  act('fb.clear', function () {
    ['fbTitle', 'fbContent', 'fbContact'].forEach(function (id) {
      var n = document.getElementById(id);
      if (n) n.value = '';
    });
    var t = document.getElementById('fbTitle');
    if (t) t.focus();
  });

  /* ══════════════════════════════════════════════════════════════════════════
     §12  视图 · 账号：资料 / 偏好 / 登录与安全
     ══════════════════════════════════════════════════════════════════════════ */

  function profileHtml() {
    return pageHead({
      title: '资料',
      sub: '基本信息、头像、用户名与密码。改用户名或密码后需要重新登录。',
      actions: '<button class="btn sm ghost" data-act="account.reloadProfile">' + icon('refresh', 13) + '刷新</button>'
    }) +
    card({
      title: '基本信息',
      flush: true,
      body: '<div class="stats" id="accStats" style="border:0">' +
        statCell('用户 ID', '…') + statCell('用户名', '…') + statCell('角色', '…') +
        statCell('邮箱', '…') + statCell('注册时间', '…') + statCell('最近登录', '…') + '</div>',
      footer:
        '<span class="av lg" id="accAv" title="点击更换头像" data-act="account.pickAvatar" style="cursor:pointer">?</span>' +
        '<button class="btn sm" data-act="account.pickAvatar">更换头像</button>' +
        '<button class="btn sm ghost" data-act="account.resetAvatar">恢复默认</button>' +
        '<span class="sp"></span><span class="hint" style="margin:0">png / jpg / webp，自动居中裁剪为 128×128</span>'
    }) +
    '<div class="split even mt-16">' +
      '<div>' + card({
        title: '修改用户名',
        desc: '用户 ID 不可修改。修改用户名需验证当前密码，成功后需用新用户名重新登录。',
        body:
          '<div class="field"><label for="unNew">新用户名 <span class="opt">2-24 位，不能是纯数字</span></label>' +
            '<input class="input" id="unNew" maxlength="24" placeholder="新用户名" autocomplete="off"></div>' +
          '<div class="field"><label for="unPass">当前密码</label>' +
            '<input class="input" id="unPass" type="password" placeholder="验证当前密码" autocomplete="current-password"></div>' +
          '<button class="btn" id="unBtn" data-act="account.changeUsername">确认修改</button>'
      }) + '</div>' +
      '<div>' + card({
        title: '修改密码',
        desc: '修改成功后所有已登录设备都需要重新登录。',
        body:
          '<div class="field"><label for="pwOld">当前密码</label>' +
            '<input class="input" id="pwOld" type="password" autocomplete="current-password"></div>' +
          '<div class="field"><label for="pwNew">新密码 <span class="opt">至少 6 位</span></label>' +
            '<input class="input" id="pwNew" type="password" autocomplete="new-password"></div>' +
          '<div class="field"><label for="pwNew2">确认新密码</label>' +
            '<input class="input" id="pwNew2" type="password" autocomplete="new-password"></div>' +
          '<button class="btn" id="pwBtn" data-act="account.changePassword">确认修改</button>'
      }) + '</div>' +
    '</div>' +
    '<div class="mt-16">' + card({
      title: '邮箱绑定',
      desc: '绑定后可用邮箱验证码登录、接收登录提醒与反馈回复。<span id="emailFlowDesc"></span>',
      body:
        '<div class="row" style="margin-bottom:10px"><span class="muted small">当前邮箱</span>' +
          '<b id="curEmail" class="mono">—</b></div>' +
        '<div id="bindSection" hidden>' +
          '<div class="field"><label for="bindEmail">新邮箱</label>' +
            '<div class="row nowrap"><input class="input" id="bindEmail" type="email" placeholder="new@example.com" autocomplete="email">' +
            '<button class="btn" id="bindSend" data-act="account.sendBind" style="flex:0 0 auto;width:118px">发送验证码</button></div></div>' +
          '<div class="field"><label for="bindCode">邮箱验证码</label>' +
            '<input class="input" id="bindCode" placeholder="6 位验证码" inputmode="numeric" style="max-width:200px"></div>' +
          '<button class="btn solid" data-act="account.bindEmail">确认绑定</button>' +
        '</div>' +
        '<div id="changeSection" hidden>' +
          '<div class="field"><label for="oldCode">原邮箱验证码</label>' +
            '<div class="row nowrap"><input class="input" id="oldCode" placeholder="原邮箱收到的验证码" inputmode="numeric" style="max-width:200px">' +
            '<button class="btn" id="oldSendBtn" data-act="account.sendOldCode" style="flex:0 0 auto">发送到原邮箱</button></div></div>' +
          '<div class="field"><label for="newEmail">新邮箱</label>' +
            '<input class="input" id="newEmail" type="email" placeholder="new@example.com" autocomplete="email" style="max-width:280px"></div>' +
          '<div class="field"><label for="newCode">新邮箱验证码</label>' +
            '<div class="row nowrap"><input class="input" id="newCode" placeholder="新邮箱收到的验证码" inputmode="numeric" style="max-width:200px">' +
            '<button class="btn" id="newSendBtn" data-act="account.sendNewCode" style="flex:0 0 auto">发送到新邮箱</button></div></div>' +
          '<button class="btn solid" data-act="account.changeEmail">确认换绑</button>' +
        '</div>'
    }) + '</div>' +
    '<div class="mt-16">' + card({
      title: '注销账号',
      desc: '注销后该账号的数据会从数据库<b>直接删除</b>，且<b>不可恢复</b>。注销入口仅在官网控制台提供，客户端不支持注销。',
      body:
        '<div id="delAccBox">' + loading('读取注销条件…') + '</div>'
    }) + '</div>';
  }

  function fillEmailFlow() {
    var has = !!(state.me && state.me.email);
    var b = document.getElementById('bindSection');
    if (b) b.hidden = has;
    var c = document.getElementById('changeSection');
    if (c) c.hidden = !has;
    var d = document.getElementById('emailFlowDesc');
    if (d) d.textContent = has ? '换绑需先验证原邮箱。' : '尚未绑定。';
  }

  function loadProfile() {
    return api('/profile').then(function (j) {
      var u = j.data || {};
      setMe(u);
      var box = document.getElementById('accStats');
      if (box) {
        box.innerHTML = [
          statCell('用户 ID', '#' + u.id, { cls: 'mono' }),
          statCell('用户名', u.username || '—', { cls: 'sm' }),
          statCell('角色', ROLE_LABEL[u.role] || '普通用户', { cls: 'sm' }),
          statCell('邮箱', u.email || '未绑定', { cls: 'sm' }),
          statCell('注册时间', fmtDate(u.created_at), { cls: 'sm' }),
          statCell('最近登录', fmtDate(u.last_login), { cls: 'sm' })
        ].join('');
      }
      var ce = document.getElementById('curEmail');
      if (ce) ce.textContent = u.email || '未绑定';
      fillEmailFlow();
      var av = document.getElementById('accAv');
      if (av) renderAvatar(av, 46);
      paintWho();
      return loadDeleteAccount();
    }, function (e) {
      toast(e.message, 'err');
    });
  }

  /* ── 注销账号（仅在官网控制台提供；客户端没有入口） ──────────────────────
     流程：/user/account/delete-preview 拿「能否注销 + 影响范围」→ 打开确认弹窗
     （必须原样输入用户名 + 密码或邮箱验证码）→ /user/account/delete 真删。
     服务端会再校验一次凭据，前端校验只是提前拦明显的手滑。 */
  var delAccInfo = null;
  var delAccModal = null;

  function loadDeleteAccount() {
    var box = document.getElementById('delAccBox');
    if (!box) return Promise.resolve();
    return api('/user/account/delete-preview').then(function (j) {
      delAccInfo = j.data || {};
      var d = delAccInfo;
      var impact = d.impact || {};
      if (!d.canDelete) {
        box.innerHTML = '<div class="notice">' + esc(d.reason || '当前账号不支持自助注销') + '</div>';
        return;
      }
      var bits = [];
      if (Number(impact.activeKeys)) bits.push(Number(impact.activeKeys) + ' 枚有效密钥');
      if (Number(impact.feedback)) bits.push(Number(impact.feedback) + ' 条反馈');
      if (Number(impact.clientLogs)) bits.push(Number(impact.clientLogs) + ' 份客户端日志');
      box.innerHTML =
        '<div class="callout warn">' + icon('alert', 15) +
          '<div><b>注销后不可恢复。</b>账号与你在数据库里的个人数据会被<b>直接删除</b>；' +
          '密钥与反馈随账号一并失效。</div></div>' +
        (d.notice ? '<div class="notice" style="margin-top:10px">' + esc(d.notice) + '</div>' : '') +
        (bits.length
          ? '<div class="hint" style="margin-top:10px">你名下有 ' + esc(bits.join('、')) + '，注销后将全部失效。</div>'
          : '<div class="hint" style="margin-top:10px">当前名下没有密钥或反馈。</div>') +
        '<button class="btn danger" data-act="account.delOpen" style="margin-top:12px">注销账号</button>';
    }, function (e) {
      delAccInfo = null;
      box.innerHTML = '<div class="notice">注销条件读取失败：' + esc(e.message) + '</div>';
    });
  }

  /** 注销确认弹窗：输入用户名 + （密码 或 邮箱验证码）。 */
  function openDeleteAccountModal() {
    var d = delAccInfo || {};
    var needPwd = !!d.requirePassword;
    var needCode = !!d.requireEmailCode;
    var body =
      '<div class="callout bad">' + icon('alert', 15) +
        '<div>这一步会<b>永久删除</b>账号，数据库里的相关数据随即清除，无法撤销。' +
        '如果你只是想换个用户名，请用上面的「修改用户名」。</div></div>' +
      '<div class="field" style="margin-top:14px"><label for="delAccConfirm">请输入用户名 <span class="opt">' +
        esc(d.confirmText || d.username || '') + '</span> 以确认</label>' +
        '<input class="input" id="delAccConfirm" autocomplete="off" placeholder="' +
        esc(d.confirmText || d.username || '') + '"></div>' +
      (needPwd
        ? '<div class="field"><label for="delAccPass">当前密码</label>' +
            '<input class="input" id="delAccPass" type="password" autocomplete="current-password" placeholder="用于确认是你本人"></div>'
        : '') +
      (needCode
        ? '<div class="field"><label for="delAccCode">邮箱验证码</label>' +
            '<div class="row nowrap"><input class="input" id="delAccCode" placeholder="' +
            esc(d.email || '绑定邮箱') + ' 收到的 6 位验证码" inputmode="numeric">' +
            '<button class="btn" id="delAccSend" data-act="account.delSend" style="flex:0 0 auto;width:126px">发送验证码</button></div></div>'
        : '') +
      '<div class="hint">' +
        (needPwd && needCode
          ? '密码与邮箱验证码<b>填任意一个</b>即可通过身份确认。'
          : needPwd
            ? '本账号未绑定邮箱，请用<b>登录密码</b>确认身份。'
            : '请用<b>绑定邮箱收到的验证码</b>确认身份。') +
        '</div>';
    var m = openModal({
      title: '注销账号 · ' + (d.username || ''),
      width: 'narrow',
      body: body,
      footer: '<div class="sp"></div><button class="btn" data-close>取消</button>' +
        '<button class="btn danger" id="delAccOk" data-act="account.delConfirm">确认注销</button>'
    });
    delAccModal = m;
    m.footer.querySelector('[data-close]').addEventListener('click', function () { m.close(); });
  }

  act('account.delOpen', function () { openDeleteAccountModal(); });

  act('account.delSend', function (btn) {
    if (!delAccInfo || !delAccInfo.requireEmailCode) { toast('该账号没有可用邮箱', 'err'); return; }
    busy(btn, true, '发送中…');
    return api('/user/account/delete-code', 'POST', {}).then(function (j) {
      toast(j.message || '验证码已发送', 'ok');
      countdown(btn, '发送验证码');
    }, function (e) {
      toast(e.message, 'err');
      busy(btn, false, '发送验证码');
    });
  });

  act('account.delConfirm', function (btn) {
    var cEl = document.getElementById('delAccConfirm');
    var pEl = document.getElementById('delAccPass');
    var kEl = document.getElementById('delAccCode');
    var confirm = cEl ? cEl.value.trim() : '';
    var password = pEl ? pEl.value : '';
    var code = kEl ? kEl.value.trim() : '';
    var d = delAccInfo || {};
    if (!confirm) { toast('请输入用户名以确认', 'err'); return; }
    if (confirm !== String(d.confirmText || d.username || '')) {
      toast('用户名不一致，请按提示重新输入', 'err');
      if (cEl) cEl.focus();
      return;
    }
    if (!password && !code) { toast('请填写密码或邮箱验证码', 'err'); return; }
    /* 删号是不可逆操作：再给一次原生级确认，避免「填完顺手点下去」。 */
    return confirmDialog({
      title: '最后确认',
      message: '账号「' + (d.username || '') + '」将被永久注销，数据库中的相关数据会立即删除，此操作不可撤销。确定继续？',
      okText: '永久注销',
      danger: true
    }).then(function (ok) {
      if (!ok) return;
      busy(btn, true, '注销中…');
      return api('/user/account/delete', 'POST', {
        confirm: confirm,
        password: password,
        code: code
      }).then(function (j) {
        toast(j.message || '账号已注销', 'ok');
        if (delAccModal) { delAccModal.close(); delAccModal = null; }
        clearSession();
        showLoginView();
        setMsg('账号已注销，数据已从数据库删除。感谢使用，绑定邮箱现在可以重新注册。', true);
      }, function (e) {
        toast(e.message, 'err');
        busy(btn, false, '确认注销');
      });
    });
  });

  function loadPrefs() {
    return api('/profile').then(function (j) {
      setMe(j.data);
      var a = document.getElementById('tgEmailLogin');
      var b = document.getElementById('tgNotify');
      if (a) {
        a.classList.toggle('on', !!j.data.email_login_enabled);
        a.setAttribute('aria-checked', j.data.email_login_enabled ? 'true' : 'false');
      }
      if (b) {
        b.classList.toggle('on', !!j.data.login_notify_enabled);
        b.setAttribute('aria-checked', j.data.login_notify_enabled ? 'true' : 'false');
      }
    }, function (e) { toast(e.message, 'err'); });
  }

  function loadLoginLogs() {
    var box = document.getElementById('loginLogs');
    if (!box) return;
    box.innerHTML = loading();
    return api('/auth/login-logs').then(function (j) {
      var logs = j.data || [];
      /* 「谁能看 IP」只有一个事实来源：服务端对非开发者根本不 SELECT 这一列。
         这里只看返回对象里有没有这个键，不在前端比角色。 */
      var withIp = logs.length > 0 && Object.prototype.hasOwnProperty.call(logs[0], 'ip_address');
      var withApp = logs.length > 0 && Object.prototype.hasOwnProperty.call(logs[0], 'login_app');
      var stText = function (s) { return s === 'success' ? '成功' : (s === '2fa_pending' ? '待验证' : '失败'); };
      var stKind = function (s) { return s === 'success' ? 'ok' : (s === '2fa_pending' ? 'info' : 'bad'); };
      box.innerHTML = logs.length
        ? '<div class="tbl-wrap"><table class="tbl"><thead><tr>' +
            '<th style="width:160px">时间</th><th style="width:100px">结果</th>' +
            (withApp ? '<th style="width:120px">来源</th>' : '') +
            (withIp ? '<th>登录 IP</th>' : '') +
          '</tr></thead><tbody>' +
          logs.map(function (l) {
            return '<tr>' +
              '<td class="muted nowrap">' + esc(fmtDate(l.login_time)) + '</td>' +
              '<td><span class="badge ' + stKind(l.status) + '">' + stText(l.status) + '</span></td>' +
              (withApp ? '<td>' + esc(l.login_app || '—') + '</td>' : '') +
              (withIp ? '<td class="mono">' + esc(l.ip_address || '—') + '</td>' : '') +
            '</tr>';
          }).join('') + '</tbody></table></div>'
        : empty('暂无登录记录', '', 'clock');
    }, function (e) {
      box.innerHTML = empty('加载失败', e.message, 'alert');
    });
  }

  function loadSecurity() {
    return api('/profile').then(function (j) {
      setMe(j.data);
      var t = document.getElementById('tg2fa');
      if (t) {
        t.classList.toggle('on', !!j.data.two_factor_enabled);
        t.setAttribute('aria-checked', j.data.two_factor_enabled ? 'true' : 'false');
      }
      var st = document.getElementById('tfaState');
      if (st) {
        st.textContent = j.data.two_factor_enabled
          ? '已开启：密码 / 密钥登录需要邮箱验证码'
          : '未开启：仅用密码即可登录';
      }
    }, function (e) { toast(e.message, 'err'); }).then(function () {
      loadLoginLogs();
    });
  }

  /* ── 头像上传 ─────────────────────────────────────────────────────────── */
  function onAvatarFile(input) {
    var f = input.files && input.files[0];
    input.value = '';
    if (!f) return;
    if (!/^image\//.test(f.type)) { toast('请选择图片文件', 'err'); return; }
    var url = URL.createObjectURL(f);
    var img = new Image();
    img.onload = function () {
      try {
        var S = 128;
        var c = document.createElement('canvas');
        c.width = S; c.height = S;
        var r = Math.min(img.width, img.height);
        c.getContext('2d').drawImage(img, (img.width - r) / 2, (img.height - r) / 2, r, r, 0, 0, S, S);
        var data = c.toDataURL('image/jpeg', 0.85);
        api('/user/avatar', 'PUT', { avatar: data }).then(function (j) {
          state.me.avatar = (j.data && j.data.avatar) || data;
          var av = document.getElementById('accAv');
          if (av) renderAvatar(av, 46);
          paintWho();
          toast(j.message || '头像已更新', 'ok');
        }, function (e) {
          toast(e.message, 'err');
        }).then(function () {
          URL.revokeObjectURL(url);
        });
      } catch (e) {
        URL.revokeObjectURL(url);
        toast('图片处理失败', 'err');
      }
    };
    img.onerror = function () { URL.revokeObjectURL(url); toast('图片读取失败', 'err'); };
    img.src = url;
  }

  function initAccountFileInputs() {
    var av = document.getElementById('avFile');
    if (av) av.addEventListener('change', function () { onAvatarFile(av); });
  }

  var tfaTargetOn = false;

  act('account.reloadProfile', function () { loadProfile(); });

  act('account.pickAvatar', function () {
    var f = document.getElementById('avFile');
    if (f) f.click();
  });

  act('account.resetAvatar', function () {
    return api('/user/avatar', 'PUT', { avatar: '' }).then(function () {
      if (state.me) state.me.avatar = '';
      var av = document.getElementById('accAv');
      if (av) renderAvatar(av, 46);
      paintWho();
      toast('头像已恢复默认', 'ok');
    }, function (e) { toast(e.message, 'err'); });
  });

  act('account.changeUsername', function (btn) {
    var nuEl = document.getElementById('unNew');
    var pwEl = document.getElementById('unPass');
    var nu = nuEl ? nuEl.value.trim() : '';
    var pw = pwEl ? pwEl.value : '';
    if (!nu || !pw) { toast('请输入新用户名和当前密码', 'err'); return; }
    var ue = usernameErr(nu);
    if (ue) { toast(ue, 'err'); return; }
    busy(btn, true, '修改中…');
    return api('/user/change-username', 'PUT', { newUsername: nu, password: pw }).then(function (j) {
      toast((j.message || '用户名已修改') + '，请用新用户名重新登录', 'ok');
      setTimeout(function () { forceLogout(); }, 1500);
    }, function (e) {
      toast(e.message, 'err');
      busy(btn, false, '确认修改');
    });
  });

  act('account.changePassword', function (btn) {
    var oEl = document.getElementById('pwOld');
    var nEl = document.getElementById('pwNew');
    var n2El = document.getElementById('pwNew2');
    var o = oEl ? oEl.value : '';
    var n = nEl ? nEl.value : '';
    var n2 = n2El ? n2El.value : '';
    if (!o || !n) { toast('请输入当前密码和新密码', 'err'); return; }
    if (n.length < 6) { toast('新密码至少 6 位', 'err'); return; }
    if (n !== n2) { toast('两次输入的新密码不一致', 'err'); return; }
    busy(btn, true, '修改中…');
    return api('/change-password', 'POST', { oldPassword: o, newPassword: n }).then(function (j) {
      toast(j.message || '密码修改成功，请重新登录', 'ok');
      setTimeout(function () { forceLogout(); }, 1500);
    }, function (e) {
      toast(e.message, 'err');
      busy(btn, false, '确认修改');
    });
  });

  act('account.sendBind', function (btn) {
    var emEl = document.getElementById('bindEmail');
    var em = emEl ? emEl.value.trim() : '';
    if (!em) { toast('请输入新邮箱', 'err'); return; }
    busy(btn, true, '发送中…');
    return api('/user/send-bind-code', 'POST', { email: em }).then(function (j) {
      toast(j.message || '验证码已发送', 'ok');
      countdown(btn, '发送验证码');
    }, function (e) {
      toast(e.message, 'err');
      busy(btn, false, '发送验证码');
    });
  });

  act('account.bindEmail', function (btn) {
    var emEl = document.getElementById('bindEmail');
    var cEl = document.getElementById('bindCode');
    var em = emEl ? emEl.value.trim() : '';
    var c = cEl ? cEl.value.trim() : '';
    if (!em || !c) { toast('请输入新邮箱和验证码', 'err'); return; }
    busy(btn, true, '绑定中…');
    return api('/user/bind-email', 'POST', { email: em, code: c }).then(function (j) {
      toast(j.message || '邮箱绑定成功', 'ok');
      return loadProfile();
    }, function (e) {
      toast(e.message, 'err');
    }).then(function () {
      busy(btn, false, '确认绑定');
    });
  });

  act('account.sendOldCode', function (btn) {
    busy(btn, true, '发送中…');
    return api('/user/send-change-email-code', 'POST', {}).then(function (j) {
      toast(j.message || '验证码已发送到原邮箱', 'ok');
      countdown(btn, '发送到原邮箱');
    }, function (e) {
      toast(e.message, 'err');
      busy(btn, false, '发送到原邮箱');
    });
  });

  act('account.sendNewCode', function (btn) {
    var emEl = document.getElementById('newEmail');
    var em = emEl ? emEl.value.trim() : '';
    if (!em) { toast('请先填写新邮箱地址', 'err'); return; }
    if (!/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(em)) { toast('请输入有效的邮箱地址', 'err'); return; }
    busy(btn, true, '发送中…');
    return api('/user/send-bind-code', 'POST', { email: em }).then(function (j) {
      toast(j.message || '验证码已发送到新邮箱', 'ok');
      countdown(btn, '发送到新邮箱');
    }, function (e) {
      toast(e.message, 'err');
      busy(btn, false, '发送到新邮箱');
    });
  });

  act('account.changeEmail', function (btn) {
    var oEl = document.getElementById('oldCode');
    var eEl = document.getElementById('newEmail');
    var cEl = document.getElementById('newCode');
    var oldCode = oEl ? oEl.value.trim() : '';
    var newEmail = eEl ? eEl.value.trim() : '';
    var newCode = cEl ? cEl.value.trim() : '';
    if (!oldCode) { toast('请输入原邮箱收到的验证码', 'err'); return; }
    if (!newEmail) { toast('请输入新邮箱地址', 'err'); return; }
    if (!newCode) { toast('请输入新邮箱收到的验证码', 'err'); return; }
    busy(btn, true, '换绑中…');
    return api('/user/change-email', 'POST', {
      oldCode: oldCode, newEmail: newEmail, newCode: newCode
    }).then(function (j) {
      toast(j.message || '邮箱换绑成功', 'ok');
      ['oldCode', 'newEmail', 'newCode'].forEach(function (id) {
        var n = document.getElementById(id);
        if (n) n.value = '';
      });
      return loadProfile();
    }, function (e) {
      toast(e.message, 'err');
    }).then(function () {
      busy(btn, false, '确认换绑');
    });
  });

  act('account.toggle', function (btn) {
    var key = btn.dataset.key;
    var on = !btn.classList.contains('on');
    btn.classList.toggle('on', on);
    btn.setAttribute('aria-checked', on ? 'true' : 'false');
    var payload = {};
    payload[key] = on;
    return api('/user/settings', 'PUT', payload).then(function () {
      if (state.me) state.me[key] = on ? 1 : 0;
      toast('设置已保存', 'ok');
    }, function (e) {
      btn.classList.toggle('on', !on);
      btn.setAttribute('aria-checked', !on ? 'true' : 'false');
      toast(e.message, 'err');
    });
  });

  act('account.logsRefresh', function () { loadLoginLogs(); });

  act('account.tfaOpen', function () {
    if (!state.me || !state.me.email) { toast('请先绑定邮箱再管理双重验证', 'err'); return; }
    var sw = document.getElementById('tg2fa');
    tfaTargetOn = !(sw && sw.classList.contains('on'));
    var tip = document.getElementById('tfaPanelTip');
    if (tip) {
      tip.innerHTML = (tfaTargetOn
        ? '开启后，密码 / 密钥登录需额外输入邮箱验证码。'
        : '关闭后，密码 / 密钥登录将不再需要第二重验证。') +
        '请先验证绑定邮箱：<b>' + esc(state.me.email) + '</b>';
    }
    var code = document.getElementById('tfaCode');
    if (code) code.value = '';
    var panel = document.getElementById('tfaPanel');
    if (panel) panel.hidden = false;
  });

  act('account.tfaCancel', function () {
    var panel = document.getElementById('tfaPanel');
    if (panel) panel.hidden = true;
  });

  act('account.tfaSend', function (btn) {
    busy(btn, true, '发送中…');
    return api('/auth/2fa/send-code', 'POST', {}).then(function (j) {
      toast(j.message || '验证码已发送', 'ok');
      countdown(btn, '发送验证码');
    }, function (e) {
      toast(e.message, 'err');
      busy(btn, false, '发送验证码');
    });
  });

  act('account.tfaConfirm', function (btn) {
    var cEl = document.getElementById('tfaCode');
    var c = cEl ? cEl.value.trim() : '';
    if (!c) { toast('请输入验证码', 'err'); return; }
    busy(btn, true, '验证中…');
    return api('/user/2fa', 'POST', { enabled: tfaTargetOn, code: c }).then(function (j) {
      if (state.me) state.me.two_factor_enabled = tfaTargetOn ? 1 : 0;
      var sw = document.getElementById('tg2fa');
      if (sw) {
        sw.classList.toggle('on', tfaTargetOn);
        sw.setAttribute('aria-checked', tfaTargetOn ? 'true' : 'false');
      }
      var panel = document.getElementById('tfaPanel');
      if (panel) panel.hidden = true;
      toast(j.message || '已保存', 'ok');
      loadSecurity();
    }, function (e) {
      toast(e.message, 'err');
    }).then(function () {
      busy(btn, false, '确认');
    });
  });

  /* ══════════════════════════════════════════════════════════════════════════
     §13  视图 · 管理：运营
     ══════════════════════════════════════════════════════════════════════════ */

  function num(v, d) { return (v === undefined || v === null || v === '') ? d : v; }

  function loadOpsStats() {
    var box = document.getElementById('admStats');
    if (!box) return;
    return api('/stats').then(function (j) {
      var d = j.data || {};
      box.innerHTML = [
        statCell('总用户数', d.totalUsers != null ? d.totalUsers : '—'),
        statCell('活跃用户', d.activeUsers != null ? d.activeUsers : '—'),
        statCell('密钥总数', d.totalKeys != null ? d.totalKeys : '—'),
        statCell('有效密钥', d.activeKeys != null ? d.activeKeys : '—'),
        statCell('24h 登录成功', d.loginsToday != null ? d.loginsToday : '—', { cls: 'ok' }),
        statCell('24h 登录失败', d.failedLogins != null ? d.failedLogins : '—', { cls: d.failedLogins ? 'bad' : '' }),
        statCell('功能使用总次数', d.totalUsage != null ? d.totalUsage : '—')
      ].join('');
    }, function (e) {
      box.innerHTML = statCell('站点统计', '读取失败：' + e.message, { cls: 'sm' });
    });
  }

  function saveSetting(payload, okMsg) {
    return api('/admin/settings', 'PUT', payload).then(function (j) {
      toast(j.message || okMsg || '已保存', 'ok');
      return j;
    });
  }

  function loadOpsSettings() {
    return api('/admin/settings').then(function (j) {
      var d = j.data || {};
      var setVal = function (id, v) { var n = document.getElementById(id); if (n) n.value = v; };
      setVal('annText', d.announcement || '');
      setVal('toolExp', d.tool_expire || '');
      setVal('minVer', d.min_client_version || '');
      /* 缺键按默认值处理，与服务端 seed 一致：官网下载默认开、内测默认关、云端更新默认开。 */
      var tgDl = document.getElementById('tgDlOpen');
      if (tgDl) tgDl.classList.toggle('on', d.site_download_enabled !== '0');
      var tgIn = document.getElementById('tgInternal');
      if (tgIn) tgIn.classList.toggle('on', d.internal_stage === '1');
      var tgCu = document.getElementById('tgCloudUpdate');
      if (tgCu) tgCu.classList.toggle('on', d.cloud_update_enabled !== '0');
      /* Beta 通道（2026-12-17）：默认开启；关闭后所有客户端只拿到正式版。 */
      var tgBp = document.getElementById('tgBetaPush');
      if (tgBp) tgBp.classList.toggle('on', d.beta_push_enabled !== '0');
      var tgBf = document.getElementById('tgBetaForce');
      if (tgBf) tgBf.classList.toggle('on', d.beta_force_update === '1');
      setVal('betaVer', d.beta_version || '');
      setVal('betaDate', d.beta_build_date || '');
      setVal('betaUrl', d.beta_download_url || '');
      setVal('betaNote', d.beta_changelog || '');
    }, function (e) {
      toast(e.message, 'err');
    });
  }


  function opsRender() {
    el.inner.innerHTML =
      pageHead({
        title: '运营',
        sub: '站点统计、到期与版本闸门、官网展示与公告。改动即时生效，不需要重新部署。',
        actions: '<button class="btn sm ghost" data-act="ops.reload">' + icon('refresh', 13) + '刷新</button>'
      }) +
      '<div class="stats" id="admStats">' + statCell('站点统计', '加载中…', { cls: 'sm' }) + '</div>' +

      '<div class="split even mt-16">' +
        '<div>' + card({
          title: '到期与版本闸门',
          desc: '整包到期时间与客户端版本底线。',
          body:
            '<div class="field"><label for="toolExp">工具到期时间</label>' +
              '<div class="row nowrap"><input class="input" id="toolExp" type="date" style="max-width:190px">' +
                '<button class="btn" data-act="ops.saveExpire">保存</button>' +
                '<button class="btn ghost" data-act="ops.clearExpire">清除</button></div>' +
              '<div class="hint">留空 = 永不过期；到期后所有客户端被拦截。</div></div>' +
            '<div class="field"><label for="minVer">客户端版本底线</label>' +
              '<div class="row nowrap"><input class="input mono" id="minVer" placeholder="如 1.1.4.0" style="max-width:190px">' +
                '<button class="btn" data-act="ops.saveMinVer">保存</button>' +
                '<button class="btn ghost" data-act="ops.clearMinVer">关闭闸门</button></div>' +
              '<div class="hint">按 User-Agent 识别版本；低于底线的客户端所有业务请求返回 426。留空 = 不限制。</div></div>'
        }) + '</div>' +

        '<div>' + card({
          title: '官网展示',
          desc: '决定官网首页的对外口径。官网实时读取该设置，切换后刷新页面即生效。',
          body:
            '<div class="label">对外口径</div>' +
            '<div class="hint">全部功能免费（无会员、无卡密、无次数限制）。' +
              '阶段选择已随付费体系下线，官网固定显示「免费使用」。</div>' +
            '<div class="hr"></div>' +
            switchRow('官网下载', '只关官网：收起下载区、首屏下载按钮与版本号', true, 'ops.toggle',
              'data-key="site_download_enabled" id="tgDlOpen"') +
            switchRow('内测阶段', '全站总闸：官网<b>和</b>控制台一起收起下载入口，' +
              '<span class="mono">/assets</span> 直链返回 403。开启后「官网下载」不再起作用。', false, 'ops.toggle',
              'data-key="internal_stage" id="tgInternal"') +
            switchRow('云端更新', '客户端自更新通道。关闭后只停自更新，不影响手动下载，与「内测阶段」正交。',
              true, 'ops.toggle', 'data-key="cloud_update_enabled" id="tgCloudUpdate"')
        }) + '</div>' +
      '</div>' +

      /* 订阅开关卡片已随订阅体系移除（2026-12-05）：
         免费版下没有「强制订阅」与「试用天数」可配，
         保留只会让管理员以为还能切回付费模式。 */

      '<div class="mt-16">' + card({
        title: '云端更新 · Beta 通道',
        desc: '正式版客户端默认只检查正式版；用户必须在设置里勾选「接收 Beta 测试版更新推送」后，才会请求 Beta 通道。关闭下方总开关可随时暂停 Beta 推送。',
        body:
          switchRow('开启 Beta 推送', '总开关。关闭后即使客户端勾选接收 Beta，也只会返回正式版。',
            true, 'ops.toggle', 'data-key="beta_push_enabled" id="tgBetaPush"') +
          '<div class="hr"></div>' +
          '<div class="grid-2 mt-12">' +
            '<div class="field"><label for="betaVer">Beta 版本号</label>' +
              '<input class="input mono" id="betaVer" placeholder="如 1.0.0-beta-20261217">' +
              '<div class="hint">留空表示当前没有可推送的测试版。</div></div>' +
            '<div class="field"><label for="betaDate">发布日期</label>' +
              '<input class="input mono" id="betaDate" placeholder="如 2026-12-17"></div>' +
            '<div class="field"><label for="betaUrl">Beta 安装包地址</label>' +
              '<input class="input mono" id="betaUrl" placeholder="https://.../KunClient-Beta.exe">' +
              '<div class="hint">需已在服务端 /assets 白名单中，且扩展名以 .exe 结尾。</div></div>' +
            '<div class="field"><label>强制更新</label>' +
              switchRow('Beta 强制更新', '仅对已勾选接收 Beta 的客户端生效。', false, 'ops.toggle',
                'data-key="beta_force_update" id="tgBetaForce"') + '</div>' +
          '</div>' +
          '<div class="field"><label for="betaNote">Beta 更新日志</label>' +
            '<textarea class="textarea" id="betaNote" maxlength="2000" style="min-height:78px" ' +
              'placeholder="这一版 Beta 改了什么（纯文本，支持换行）"></textarea></div>' +
          '<button class="btn solid" data-act="ops.saveBeta">保存 Beta 配置</button>'
      }) + '</div>' +

      '<div class="mt-16">' + card({
        title: '公告设置',
        desc: '发布后显示在所有用户控制台概览顶部；清空内容并保存即撤销公告。',
        body:
          '<textarea class="textarea" id="annText" maxlength="1000" style="min-height:90px" ' +
            'placeholder="公告内容（留空 = 撤销公告）"></textarea>' +
          '<button class="btn solid mt-8" id="annSaveBtn" data-act="ops.saveAnn">发布公告</button>'
      }) + '</div>';

    loadOpsStats();
    loadOpsSettings();
  }

  act('ops.reload', function () { loadOpsStats(); loadOpsSettings(); });

  act('ops.toggle', function (b) {
    var on = !b.classList.contains('on');
    b.classList.toggle('on', on);
    b.setAttribute('aria-checked', on ? 'true' : 'false');
    var payload = {};
    payload[b.dataset.key] = on ? '1' : '0';
    return saveSetting(payload, '已保存').catch(function (e) {
      b.classList.toggle('on', !on);
      toast(e.message, 'err');
    });
  });

  act('ops.saveExpire', function (btn) {
    var n = document.getElementById('toolExp');
    busy(btn, true, '保存中…');
    return saveSetting({ tool_expire: (n && n.value) || '' })
      .catch(function (e) { toast(e.message, 'err'); })
      .then(function () { busy(btn, false, '保存'); });
  });

  act('ops.clearExpire', function () {
    return saveSetting({ tool_expire: '' }, '已设为永不过期').then(function () {
      var n = document.getElementById('toolExp');
      if (n) n.value = '';
    }, function (e) { toast(e.message, 'err'); });
  });

  act('ops.saveMinVer', function (btn) {
    var n = document.getElementById('minVer');
    var v = String((n && n.value) || '').trim();
    if (v && !/^\d+(\.\d+)*$/.test(v)) { toast('版本号格式不正确（如 1.1.4.0）', 'err'); return; }
    busy(btn, true, '保存中…');
    return saveSetting({ min_client_version: v }, v ? '版本底线已保存：' + v : '版本闸门已关闭')
      .catch(function (e) { toast(e.message, 'err'); })
      .then(function () { busy(btn, false, '保存'); });
  });

  act('ops.clearMinVer', function () {
    return saveSetting({ min_client_version: '' }, '版本闸门已关闭').then(function () {
      var n = document.getElementById('minVer');
      if (n) n.value = '';
    }, function (e) { toast(e.message, 'err'); });
  });

  act('ops.saveBeta', function (btn) {
    var val = function (id) { var n = document.getElementById(id); return n ? String(n.value || '').trim() : ''; };
    var ver = val('betaVer');
    var url = val('betaUrl');
    if (url && !/^https?:\/\//i.test(url)) { toast('Beta 安装包地址需以 http(s):// 开头', 'err'); return; }
    busy(btn, true, '保存中…');
    return saveSetting({
      beta_version: ver,
      beta_build_date: val('betaDate'),
      beta_download_url: url,
      beta_changelog: val('betaNote')
    }, ver ? 'Beta 配置已保存：' + ver : 'Beta 配置已保存（当前不推送测试版）')
      .catch(function (e) { toast(e.message, 'err'); })
      .then(function () { busy(btn, false, '保存 Beta 配置'); });
  });

  act('ops.saveAnn', function (btn) {
    var n = document.getElementById('annText');
    busy(btn, true, '保存中…');
    return saveSetting({ announcement: (n && n.value) || '' }, '公告已更新')
      .catch(function (e) { toast(e.message, 'err'); })
      .then(function () { busy(btn, false, '发布公告'); });
  });

  /* ══════════════════════════════════════════════════════════════════════════
     §15  视图 · 管理：用户（用户管理 + 反馈管理 + 登录日志）
     ══════════════════════════════════════════════════════════════════════════ */

  var USERS = [];
  var MODAL_USER = null;
  var userModalApi = null;


  function statusCell(u) {
    if (u.banActive) {
      if (u.banKind === 'manual') {
        return '<span class="badge bad" title="管理员手工永久封禁"><span class="dot"></span>已封禁 · 永久</span>';
      }
      var until = u.banUntil ? String(u.banUntil).slice(0, 10) : '';
      return '<span class="badge bad" title="环境检测自动封禁' + (until ? '，到期 ' + until : '') + '">' +
        '<span class="dot"></span>环境封禁' + (until ? ' · ' + until : '') + '</span>';
    }
    return u.status === 'active'
      ? '<span class="badge ok"><span class="dot"></span>正常</span>'
      : '<span class="badge"><span class="dot"></span>禁用</span>';
  }

  function onlineCell(u) {
    if (u.online) return '<span class="badge ok"><span class="dot"></span>在线</span>';
    var seen = u.lastSeenAt || u.last_login;
    return seen
      ? '<span class="badge"><span class="dot"></span>离线</span>'
      : '<span class="muted">—</span>';
  }

  /* 2026-12-30：管理用户列表/弹窗直接展示订阅时长（/api/v2/users 的 u.subscription 对所有管理员下发）。 */
  var USER_SUB_SRC = {
    order: '在线支付', afdian: '爱发电', redeem: '兑换码', admin: '管理员开通',
    trial: '免费试用', legacy: '历史会员', key: '卡密激活'
  };
  function userSubDay(t) {
    var s = String(t || '');
    return s.length >= 10 ? s.slice(0, 10) : s;
  }
  function userSubTip(u) {
    var s = u.subscription;
    if (!s) return '未订阅';
    var tip = (s.planName || s.planCode || '订阅') + (s.permanent ? ' · 永久' : (Number(s.daysLeft) > 0 ? ' · 剩余 ' + Number(s.daysLeft) + ' 天' : ' · 已到期'));
    if (s.periodStart && s.periodEnd) tip += '\n' + userSubDay(s.periodStart) + ' 至 ' + userSubDay(s.periodEnd);
    if (s.source) tip += '\n来源：' + (USER_SUB_SRC[s.source] || s.source);
    return tip;
  }
  function userSubBadge(u) {
    if (u.role === 'admin' || u.role === 'developer') return '<span class="badge info">免订阅</span>';
    var s = u.subscription;
    if (!s) return '<span class="muted">未订阅</span>';
    if (s.permanent) return '<span class="badge ok">永久</span>';
    var days = Number(s.daysLeft) || 0;
    if (days > 0) {
      return '<span class="badge ' + (s.status === 'trialing' ? 'info' : 'ok') + '">' +
        (s.status === 'trialing' ? '试用 ' : '') + '剩余 ' + days + ' 天</span>';
    }
    return '<span class="badge bad">已到期</span>';
  }
  function userSubCell(u) {
    if (u.role === 'admin' || u.role === 'developer') return userSubBadge(u);
    var s = u.subscription;
    if (!s) return userSubBadge(u);
    var plan = esc(s.planName || s.planCode || '订阅');
    var sub = '';
    if (s.permanent) sub = plan + ' · 永久有效';
    else if (s.periodEnd) sub = plan + (Number(s.daysLeft) > 0 ? ' · 至 ' : ' · ') + userSubDay(s.periodEnd) + (Number(s.daysLeft) > 0 ? '' : ' 到期');
    return '<div title="' + esc(userSubTip(u)) + '" style="cursor:help">' +
      '<div>' + userSubBadge(u) + '</div>' +
      (sub ? '<div class="muted" style="font-size:11px;white-space:normal">' + sub + '</div>' : '') +
      '</div>';
  }
  function userSubBrief(u) {
    if (u.role === 'admin' || u.role === 'developer') return '<b>免订阅</b>（管理员 / 开发者账号）';
    var s = u.subscription;
    if (!s) return '<b>未订阅</b>';
    var name = esc(s.planName || s.planCode || '订阅');
    var src = s.source && s.source !== 'trial' ? ' · 来源：' + esc(USER_SUB_SRC[s.source] || s.source) : '';
    if (s.permanent) return '<b>永久订阅</b> · ' + name + src;
    var days = Number(s.daysLeft) || 0;
    if (days > 0) {
      var span = (s.periodStart && s.periodEnd) ? '（' + userSubDay(s.periodStart) + ' 至 ' + userSubDay(s.periodEnd) + '）' : '';
      return '<b>剩余 ' + days + ' 天</b> · ' + name + (s.status === 'trialing' ? '（试用中）' : '') + span + src;
    }
    return '<b>已到期</b> · ' + name + ' · ' + userSubDay(s.periodEnd) + src;
  }

  function renderUsers() {
    var box = document.getElementById('admUsers');
    if (!box) return;
    var searchEl = document.getElementById('usrSearch');
    var statusEl = document.getElementById('usrStatusSel');
    var roleEl = document.getElementById('usrRoleSel');
    var q = (searchEl ? searchEl.value : '').trim().toLowerCase();
    var st = statusEl ? statusEl.value : '';
    var role = roleEl ? roleEl.value : '';

    var matchStatus = function (u) {
      if (!st) return true;
      if (st === 'active') return !u.banActive && u.status === 'active';
      if (st === 'banned-env') return u.banActive && u.banKind !== 'manual';
      if (st === 'banned-manual') return u.banActive && u.banKind === 'manual';
      if (st === 'disabled') return u.status === 'disabled';
      return true;
    };
    var filtered = USERS.filter(function (u) {
      if (q && !((u.username || '').toLowerCase().indexOf(q) >= 0 ||
        (u.email || '').toLowerCase().indexOf(q) >= 0 ||
        String(u.id).indexOf(q) >= 0)) return false;
      if (role && u.role !== role) return false;
      return matchStatus(u);
    });

    if (!USERS.length) {
      box.innerHTML = empty(myRank() < 2 ? '名下暂无用户' : '暂无用户', '', 'users');
      return;
    }
    if (!filtered.length) {
      box.innerHTML = empty('没有符合筛选条件的用户', '换个关键词或清空筛选条件试试。', 'filter');
      return;
    }

    var dev = myRank() >= 3;
    box.innerHTML = '<div class="tbl-wrap"><table class="tbl"><thead><tr>' +
      '<th style="width:60px">ID</th><th>用户名</th><th>邮箱</th><th style="width:110px">角色</th>' +
      '<th style="width:160px">订阅时长</th>' +
      '<th style="width:150px">状态</th>' +
      '<th style="width:80px">在线</th><th style="width:130px">最近登录</th><th style="width:310px"></th>' +
      '</tr></thead><tbody>' +
      filtered.map(function (u) {
        var ro = u.canManage === false;
        var lock = ro ? ' disabled title="权限不足：不能管理同级或更高等级"' : '';
        var roleBadge = '<span class="badge ' + (ROLE_BADGE[u.role] || '') + '">' +
          esc(ROLE_LABEL[u.role] || '普通用户') + '</span>' + (ro ? ' <span class="badge">只读</span>' : '');
        var unban = (u.banActive && u.banKind !== 'manual' && myRank() >= 3)
          ? '<button class="btn sm" data-act="au.unban" data-id="' + Number(u.id) + '">解封</button>' : '';
        /* 开发者（rank 3）：直接管理该用户的订阅时间（增减天数 / 指定到期日 / 永久 / 撤销）。 */
        var subBtn = dev
          ? '<button class="btn sm" data-act="au.sub" data-id="' + Number(u.id) + '">' + icon('clock', 12) + '订阅</button>' : '';
        return '<tr>' +
          '<td class="mono muted">#' + Number(u.id) + '</td>' +
          '<td class="strong">' + esc(u.username) + '</td>' +
          '<td class="muted">' + esc(u.email || '—') + '</td>' +
          '<td>' + roleBadge + '</td>' +
          '<td>' + userSubCell(u) + '</td>' +
          '<td>' + statusCell(u) + '</td>' +
          '<td>' + onlineCell(u) + '</td>' +
          '<td class="muted nowrap">' + esc(fmtDate(u.last_login)) + '</td>' +
          '<td><div class="cell-actions">' +
            subBtn +
            '<button class="btn sm ghost"' + lock + ' data-act="au.manage" data-id="' + Number(u.id) + '">管理</button>' +
            unban +
            '<button class="btn sm danger"' + lock + ' data-act="au.kick" data-id="' + Number(u.id) + '">下线</button>' +
            '<button class="btn sm danger"' + lock + ' data-act="au.del" data-id="' + Number(u.id) + '">删除</button>' +
          '</div></td>' +
        '</tr>';
      }).join('') +
      '</tbody></table></div>' +
      '<div class="panel-f small muted">共 ' + USERS.length + ' 个用户，当前显示 ' + filtered.length + ' 个</div>';
  }

  function loadUsers() {
    if (myRank() < 1) return Promise.resolve();
    var box = document.getElementById('admUsers');
    if (box) box.innerHTML = loading();
    return api('/users').then(function (j) {
      USERS = j.data || [];
      if (typeof j.actorRank === 'number') state.actorRank = j.actorRank;
      renderUsers();
    }, function (e) {
      if (box) box.innerHTML = empty('加载失败', e.message, 'alert');
      toast(e.message, 'err');
    });
  }

  function optHtml(v, label, sel) {
    return '<option value="' + v + '"' + (sel === v ? ' selected' : '') + '>' + label + '</option>';
  }

  function userModalBody(u) {
    return '<div class="sec"><div class="t">概要</div>' +
        '<div class="cur">ID <b>#' + Number(u.id) + '</b> · 角色 <b>' + esc(ROLE_LABEL[u.role] || '') +
          '</b> · 状态 <b>' + (u.status === 'active' ? '正常' : '禁用') + '</b> · 注册 ' +
          esc(fmtDate(u.created_at)) + '</div>' +
        '<div class="cur">最近登录 ' + esc(fmtDate(u.last_login)) + '</div>' +
        '<div class="cur">订阅：' + userSubBrief(u) + '</div>' +
      '</div>' +
      '<div class="sec"><div class="t">基本信息</div>' +
        '<div class="cur" style="margin-bottom:8px">当前用户名 <b>' + esc(u.username) + '</b> · 邮箱 <b>' +
          esc(u.email || '未绑定') + '</b></div>' +
        '<div class="row nowrap" style="margin-bottom:8px">' +
          '<input class="input" id="muName" placeholder="新用户名（留空 = 不改）">' +
          '<input class="input" id="muEmail" placeholder="新邮箱（留空 = 不改）">' +
          '<button class="btn" data-act="um.saveBasic" style="flex:0 0 auto">保存</button>' +
        '</div>' +
        '<div class="row nowrap">' +
          '<select class="select" id="muRole">' +
            optHtml('user', '角色：普通用户', u.role) +
            /* 订阅用户只能由订阅状态自动授予：当前是订阅用户时展示为选中项（提示来源），
               不提供给其他角色手动选择；订阅失效/撤销后服务端会自动回落为普通用户。 */
            (u.role === 'subscriber'
              ? optHtml('subscriber', '角色：订阅用户（随订阅自动授予）', u.role) : '') +
            '<option value="admin" data-min-rank="3"' + (u.role === 'admin' ? ' selected' : '') +
              '>角色：管理员</option>' +
            '<option value="developer" data-min-rank="3"' + (u.role === 'developer' ? ' selected' : '') +
              '>角色：开发者</option>' +
          '</select>' +
          '<select class="select" id="muStatus">' +
            optHtml('active', '状态：正常', u.status) + optHtml('banned', '状态：禁用', u.status) +
          '</select>' +
          '<button class="btn" data-act="um.saveRole" style="flex:0 0 auto">应用</button>' +
        '</div>' +
      '</div>' +
      '<div class="sec"><div class="t">修改用户 ID（级联迁移密钥 / 日志 / 反馈）</div>' +
        '<div class="row nowrap"><input class="input" id="muNewId" type="number" min="1" placeholder="新 ID（正整数）">' +
        '<button class="btn" data-act="um.changeId" style="flex:0 0 auto">修改 ID</button></div>' +
      '</div>' +
      '<div class="sec"><div class="t">重置密码</div>' +
        '<div class="row nowrap"><input class="input" id="muNewPwd" type="text" placeholder="新密码（至少 6 位）">' +
        '<button class="btn" data-act="um.resetPwd" style="flex:0 0 auto">重置密码</button></div>' +
      '</div>';
  }

  function openUserModal(id) {
    var u = USERS.filter(function (x) { return Number(x.id) === Number(id); })[0];
    if (!u) { toast('用户不存在', 'err'); return; }
    MODAL_USER = u;
    if (userModalApi) userModalApi.close();
    var m = openModal({
      title: '用户管理 · ' + u.username,
      width: 'wide',
      body: userModalBody(u),
      footer: '<span class="small muted">同级或更高等级账号为只读，服务端会再挡一次。</span>' +
        '<div class="sp"></div><button class="btn" data-close>关闭</button>'
    });
    userModalApi = m;
    m.footer.querySelector('[data-close]').addEventListener('click', function () { m.close(); });
    /* 弹窗里的角色下拉同样按等级禁用越级选项（管理员不能把谁提成开发者）。 */
    var opts = m.body.querySelectorAll('option[data-min-rank]');
    for (var i = 0; i < opts.length; i++) {
      var need = parseInt(opts[i].dataset.minRank, 10) || 0;
      if (myRank() < need) {
        opts[i].disabled = true;
        if (opts[i].selected) {
          var sel = opts[i].parentElement;
          var list = sel.options;
          for (var j = 0; j < list.length; j++) {
            if (!list[j].disabled) { sel.value = list[j].value; break; }
          }
        }
      }
    }
  }

  function refreshUserModal() {
    if (!MODAL_USER) return Promise.resolve();
    var id = MODAL_USER.id;
    return loadUsers().then(function () {
      var again = USERS.filter(function (x) { return Number(x.id) === Number(id); })[0];
      if (again) openUserModal(again.id);
    });
  }

  function openAddUser() {
    var m = openModal({
      title: '新增用户',
      width: 'narrow',
      body:
        '<div class="field"><label for="auName">用户名 <span class="opt">2-24 位，不能是纯数字</span></label>' +
          '<input class="input" id="auName" maxlength="24" placeholder="新用户名" autocomplete="off"></div>' +
        '<div class="field"><label for="auPass">初始密码 <span class="opt">至少 6 位</span></label>' +
          '<input class="input" id="auPass" type="text" placeholder="初始密码" autocomplete="off"></div>' +
        '<div class="field mb-0"><label for="auRole">角色</label>' +
          '<select class="select" id="auRole">' +
            '<option value="user">普通用户</option>' +
            '<option value="admin" data-min-rank="3">管理员（仅开发者可分配）</option>' +
            '<option value="developer" data-min-rank="3">开发者（仅开发者可分配）</option>' +
          '</select></div>',
      footer: '<div class="sp"></div><button class="btn ghost" data-close>取消</button>' +
        '<button class="btn solid" data-ok>创建用户</button>'
    });
    m.footer.querySelector('[data-close]').addEventListener('click', function () { m.close(); });
    m.footer.querySelector('[data-ok]').addEventListener('click', function (e) {
      var btn = e.currentTarget;
      var nameEl = document.getElementById('auName');
      var passEl = document.getElementById('auPass');
      var roleEl = document.getElementById('auRole');
      var u = nameEl ? nameEl.value.trim() : '';
      var p = passEl ? passEl.value : '';
      if (!u || !p) { toast('请填写用户名和密码', 'err'); return; }
      var ue = usernameErr(u);
      if (ue) { toast(ue, 'err'); return; }
      busy(btn, true, '创建中…');
      api('/users', 'POST', {
        username: u, password: p, role: roleEl ? roleEl.value : 'user'
      }).then(function (j) {
        toast(j.message || '已创建', 'ok');
        m.close();
        loadUsers();
      }, function (err) {
        toast(err.message, 'err');
      }).then(function () {
        busy(btn, false, '创建用户');
      });
    });
    var opts = m.body.querySelectorAll('option[data-min-rank]');
    for (var i = 0; i < opts.length; i++) {
      if (myRank() < (parseInt(opts[i].dataset.minRank, 10) || 0)) opts[i].disabled = true;
    }
  }

  function loadAdminFeedback() {
    if (myRank() < 2) return Promise.resolve();
    var box = document.getElementById('admFb');
    if (!box) return Promise.resolve();
    box.innerHTML = loading();
    return api('/feedback?limit=100').then(function (j) {
      var openNode = document.getElementById('admFbOpen');
      if (openNode) openNode.textContent = '待处理 ' + (j.openCount || 0);
      var list = j.data || [];
      box.innerHTML = list.length
        ? list.map(function (f) {
          var st = FB_STATUS[f.status] || [f.status, ''];
          return '<div class="item">' +
            '<div class="item-h"><b>#' + Number(f.id) + ' ' + esc(f.title) + '</b>' +
              '<span class="badge ' + st[1] + '">' + esc(st[0]) + '</span>' +
              '<span class="item-meta">' + esc(f.username || '—') + '<span class="sep">·</span>' +
                esc(FB_CAT[f.category] || f.category) + '<span class="sep">·</span>' +
                esc(fmtDate(f.created_at)) + '</span>' +
              '<span class="sp"></span>' +
              '<button class="btn sm danger" data-act="fb.del" data-id="' + Number(f.id) + '">删除</button>' +
            '</div>' +
            '<div class="item-b">' + esc(f.content) + '</div>' +
            (f.contact ? '<div class="item-foot">联系方式：' + esc(f.contact) + '</div>' : '') +
            '<div class="item-actions">' +
              '<select class="select" id="fs-' + Number(f.id) + '" style="width:110px">' +
                '<option value="open"' + (f.status === 'open' ? ' selected' : '') + '>待处理</option>' +
                '<option value="replied"' + (f.status === 'replied' ? ' selected' : '') + '>已回复</option>' +
                '<option value="closed"' + (f.status === 'closed' ? ' selected' : '') + '>已关闭</option>' +
              '</select>' +
              '<input class="input" id="fr-' + Number(f.id) +
                '" placeholder="回复内容（用户可在「我的反馈」看到）" value="' + esc(f.reply || '') +
                '" style="flex:1;min-width:200px">' +
              '<button class="btn sm solid" data-act="fb.save" data-id="' + Number(f.id) + '">保存</button>' +
            '</div>' +
          '</div>';
        }).join('')
        : empty('暂无反馈', '', 'inbox');
    }, function (e) {
      box.innerHTML = empty('加载失败', e.message, 'alert');
    });
  }

  function loadAdminLogs() {
    if (myRank() < 2) return Promise.resolve();
    var box = document.getElementById('admLogs');
    if (!box) return Promise.resolve();
    box.innerHTML = loading();
    return api('/logs?limit=100').then(function (j) {
      var logs = j.data || [];
      var withIp = logs.length > 0 && Object.prototype.hasOwnProperty.call(logs[0], 'ip_address');
      var withApp = logs.length > 0 && Object.prototype.hasOwnProperty.call(logs[0], 'login_app');
      var stKind = function (s) { return s === 'success' ? 'ok' : (s === '2fa_pending' ? 'info' : 'bad'); };
      var stText = function (s) { return s === 'success' ? '成功' : (s === '2fa_pending' ? '待验证' : '失败'); };
      box.innerHTML = logs.length
        ? '<div class="tbl-wrap"><table class="tbl compact"><thead><tr>' +
            '<th style="width:160px">时间</th><th>用户名</th>' +
            (withApp ? '<th style="width:120px">来源</th>' : '') +
            (withIp ? '<th style="width:160px">登录 IP</th>' : '') +
            '<th style="width:100px">状态</th></tr></thead><tbody>' +
            logs.map(function (x) {
              return '<tr>' +
                '<td class="muted nowrap">' + esc(fmtDate(x.login_time)) + '</td>' +
                '<td>' + esc(x.username || '—') + '</td>' +
                (withApp ? '<td>' + esc(x.login_app || '—') + '</td>' : '') +
                (withIp ? '<td class="mono">' + esc(x.ip_address || '—') + '</td>' : '') +
                '<td><span class="badge ' + stKind(x.status) + '">' + stText(x.status) + '</span></td>' +
              '</tr>';
            }).join('') + '</tbody></table></div>'
        : empty('暂无登录日志', '', 'clock');
    }, function (e) {
      box.innerHTML = empty('加载失败', e.message, 'alert');
    });
  }

  /* ── 刷机记录（用户自查）：只显示自己的记录 ────────────────────────── */

  /// 刷机记录**只支持 Rust 客户端**上报（2026-12-12 用户要求）。
  /// 服务端是硬闸门（缺 clientKind / 值不是 rust 一律 400 拒收），
  /// 这里的文案只是把这件事说清楚，别让用户以为是「记录丢了」。
  var FLASH_RUST_NOTE =
    '<div class="callout" style="margin-bottom:16px">' +
      icon('dot', 14) +
      '<span><b>仅 Rust 客户端上报。</b>客户端每次功能操作后自动上传记录；关闭客户端时还会自动上传完整操作日志，' +
      '点「日志」即可查看详细过程。C++ 版客户端不上报，因此这里只包含 Rust 客户端产生的记录。</span>' +
    '</div>';

  /// 把一个记录数组渲染成表格 HTML（管理员页与用户页共用）。
  function flashTableHtml(rows, total) {
    if (!rows.length) {
      return empty('暂无刷机记录', '客户端每次功能操作后会自动上报一条，关闭工具时也会上传完整日志，这里会同步显示。', 'activity');
    }
    return '<div class="tbl-wrap"><table class="tbl compact"><thead><tr>' +
      '<th style="width:150px">时间</th><th>动作</th>' +
      '<th style="width:150px">设备</th><th style="width:80px">结果</th>' +
      '<th style="width:80px">耗时</th></tr></thead><tbody>' +
      rows.map(function (r) {
        var ok = Number(r.success) === 1;
        var ms = Number(r.duration_ms || 0);
        var dur = ms >= 1000 ? (ms / 1000).toFixed(1) + 's' : (ms ? ms + 'ms' : '—');
        var detail = r.message || '';
        var brief = detail.length > 60 ? detail.slice(0, 60) + '…' : detail;
        return '<tr title="' + esc(detail) + '">' +
          '<td class="muted nowrap">' + esc(fmtDate(r.created_at)) + '</td>' +
          '<td>' + esc(r.operation || '—') +
            (r.partitions ? ' <span class="muted">[' + esc(r.partitions) + ']</span>' : '') +
            (brief ? '<div class="muted" style="font-size:11px">' + esc(brief) + '</div>' : '') +
          '</td>' +
          '<td class="mono">' + esc(r.device || '—') + '</td>' +
          '<td><span class="badge ' + (ok ? 'ok' : 'bad') + '">' + (ok ? '成功' : '失败') + '</span>' +
            (Number(r.has_log) === 1
              ? ' <button class="btn sm ghost" data-act="fl.log" data-id="' + Number(r.id) + '">日志</button>'
              : '') +
          '</td>' +
          '<td class="muted nowrap">' + esc(dur) + '</td>' +
          '</tr>';
      }).join('') + '</tbody></table></div>' +
      (Number(total) > rows.length
        ? '<div style="padding:10px 16px" class="muted">共 ' + esc(String(total)) + ' 条，显示最近 ' + rows.length + ' 条</div>'
        : '');
  }

  function flashRender() {
    el.inner.innerHTML =
      pageHead({
        title: '刷机记录',
        sub: '你的刷机操作历史。记录跟账号绑定，换设备登录也能查到。',
        actions: '<button class="btn sm ghost" data-act="fl.refresh">' + icon('refresh', 13) + '刷新</button>'
      }) +
      FLASH_RUST_NOTE +
      card({ title: '我的记录', flush: true, body: '<div id="flList">' + loading() + '</div>' });
    loadMyFlashRecords();
  }

  function loadMyFlashRecords() {
    var box = document.getElementById('flList');
    if (!box) return Promise.resolve();
    box.innerHTML = loading();
    return api('/client/flash-records?limit=200').then(function (j) {
      var d = j.data || {};
      state.myFlashRecords = d.items || [];
      box.innerHTML = flashTableHtml(state.myFlashRecords, d.total || 0);
    }, function (e) {
      box.innerHTML = empty('加载失败', e.message, 'alert');
    });
  }

  act('fl.refresh', function () { loadMyFlashRecords(); });

  /* 用户查看自己某条记录的详细信息 + 完整操作日志（2026-12-22）。 */
  act('fl.log', function (elx) {
    var id = Number(elx.getAttribute('data-id'));
    if (!Number.isFinite(id) || id <= 0) return;
    var row = (state.myFlashRecords || []).filter(function (r) { return Number(r.id) === Number(id); })[0] || {};
    var m = openModal({ title: '操作日志 #' + id, width: 'wide', body: loading() });
    api('/client/flash-records/' + id + '/log').then(function (j) {
      var log = String((j.data && j.data.log) || '');
      var ok = Number(row.success) === 1;
      var ms = Number(row.duration_ms || 0);
      var dur = ms >= 1000 ? (ms / 1000).toFixed(1) + 's' : (ms ? ms + 'ms' : '—');
      var kv = [
        ['动作', row.operation || ('记录 #' + id)],
        ['时间', fmtDate(row.created_at)],
        ['结果', ok ? '成功' : '失败'],
        ['耗时', dur],
        ['设备', row.device || '—'],
        ['固件/资料目录', row.package || '—'],
        ['分区/LUN', row.partitions || '—'],
        ['客户端版本', row.app_version || '—']
      ];
      m.body.innerHTML =
        '<dl class="kv">' + kv.map(function (p) {
          return '<dt>' + esc(p[0]) + '</dt><dd>' + esc(p[1]) + '</dd>';
        }).join('') + '</dl>' +
        (row.message
          ? '<div class="sec"><div class="t">结果说明</div><div class="item-b">' + esc(row.message) + '</div></div>'
          : '') +
        '<div class="sec"><div class="t">完整操作日志</div>' +
          '<pre class="code-block" style="max-height:68vh;white-space:pre-wrap">' +
            esc(log || '这条记录没有附带日志。') + '</pre></div>';
    }, function (e) {
      m.body.innerHTML = empty('加载失败', e.message, 'alert');
    });
  });

  // 查看某条刷机记录随附的整份操作日志。
  act('af.log', function (elx) {
    var id = Number(elx.getAttribute('data-id'));
    if (!Number.isFinite(id) || id <= 0) return;
    var m = openModal({ title: '操作日志 #' + id, width: 'wide', body: loading() });
    api('/admin/flash-records/' + id + '/log').then(function (j) {
      var log = String((j.data && j.data.log) || '');
      m.body.innerHTML = '<pre class="code-block" style="max-height:68vh;white-space:pre-wrap">' +
        esc(log || '这条记录没有附带日志。') + '</pre>';
    }, function (e) {
      m.body.innerHTML = empty('加载失败', e.message, 'alert');
    });
  });

  /* ── 刷机记录（管理）：所有账号的操作回溯 ────────────────────────────── */

  /// 页面状态：筛选条件跨次渲染保留，否则每次刷新都要重填。
  var flashFilter = { username: '', device: '', operation: '', success: '', since: '' };

  function adminFlashRender() {
    el.inner.innerHTML =
      pageHead({
        title: '刷机记录',
        sub: '所有账号的刷机操作回溯：谁、什么时候、对哪台设备、做了什么、成功没有。',
        actions: '<button class="btn sm ghost" data-act="af.refresh">' + icon('refresh', 13) + '刷新</button>'
      }) +
      FLASH_RUST_NOTE +
      card({
        title: '概览',
        body: '<div id="afStats">' + loading() + '</div>'
      }) +
      card({
        title: '操作记录',
        desc: '点击行可展开完整结果与失败原因。',
        flush: true,
        body:
          '<div style="padding:12px 16px 0"><div class="toolbar">' +
            '<input class="input grow" id="afUser" placeholder="按账号筛选…" value="' + esc(flashFilter.username) + '" data-input="af.filter">' +
            '<input class="input grow" id="afDevice" placeholder="按设备筛选…" value="' + esc(flashFilter.device) + '" data-input="af.filter">' +
            '<input class="input grow" id="afOp" placeholder="按动作筛选…" value="' + esc(flashFilter.operation) + '" data-input="af.filter">' +
            '<select class="select" id="afOk" data-change="af.filter" style="width:130px">' +
              '<option value="">全部结果</option>' +
              '<option value="1"' + (flashFilter.success === '1' ? ' selected' : '') + '>仅成功</option>' +
              '<option value="0"' + (flashFilter.success === '0' ? ' selected' : '') + '>仅失败</option>' +
            '</select>' +
          '</div></div>' +
          '<div id="afList">' + loading() + '</div>'
      });
    loadFlashStats();
    loadFlashRecords();
  }

  function loadFlashStats() {
    var box = document.getElementById('afStats');
    if (!box) return Promise.resolve();
    return api('/admin/flash-records/stats').then(function (j) {
      var d = j.data || {};
      var tile = function (label, value, tone) {
        return '<div style="flex:1;min-width:120px;padding:10px 14px;border-right:1px solid var(--line)">' +
          '<div class="muted" style="font-size:11px">' + esc(label) + '</div>' +
          '<div style="font-size:20px;font-weight:700;color:' + (tone || 'inherit') + '">' + esc(String(value)) + '</div>' +
          '</div>';
      };
      box.innerHTML = '<div style="display:flex;flex-wrap:wrap">' +
        tile('总记录', d.total || 0) +
        tile('失败', d.failed || 0, 'var(--bad)') +
        tile('今日', d.today || 0) +
        tile('涉及账号', d.users || 0) +
        '</div>';
    }, function () { box.innerHTML = empty('统计加载失败', '', 'alert'); });
  }

  function loadFlashRecords() {
    var box = document.getElementById('afList');
    if (!box) return Promise.resolve();
    box.innerHTML = loading();
    var q = ['limit=200'];
    if (flashFilter.username) q.push('username=' + encodeURIComponent(flashFilter.username));
    if (flashFilter.device) q.push('device=' + encodeURIComponent(flashFilter.device));
    if (flashFilter.operation) q.push('operation=' + encodeURIComponent(flashFilter.operation));
    if (flashFilter.success) q.push('success=' + encodeURIComponent(flashFilter.success));

    return api('/admin/flash-records?' + q.join('&')).then(function (j) {
      var rows = j.data || [];
      // 管理员表格多「账号」一列，其余与用户页一致
      if (!rows.length) {
        box.innerHTML = empty('暂无刷机记录', '客户端每次功能操作后会自动上报一条，关闭工具时也会上传完整日志，这里会同步显示。', 'activity');
        return;
      }
      box.innerHTML = '<div class="tbl-wrap"><table class="tbl compact"><thead><tr>' +
        '<th style="width:150px">时间</th><th style="width:110px">账号</th>' +
        '<th>动作</th><th style="width:140px">设备</th>' +
        '<th style="width:80px">结果</th><th style="width:80px">耗时</th>' +
        '</tr></thead><tbody>' +
        rows.map(function (r) {
          var ok = Number(r.success) === 1;
          var ms = Number(r.duration_ms || 0);
          var dur = ms >= 1000 ? (ms / 1000).toFixed(1) + 's' : (ms ? ms + 'ms' : '—');
          var detail = (r.message || '');
          var brief = detail.length > 60 ? detail.slice(0, 60) + '…' : detail;
          return '<tr title="' + esc(detail) + '">' +
            '<td class="muted nowrap">' + esc(fmtDate(r.created_at)) + '</td>' +
            '<td>' + esc(r.username || ('匿名 #' + (r.user_id || '-'))) + '</td>' +
            '<td>' + esc(r.operation || '—') +
              (r.partitions ? ' <span class="muted">[' + esc(r.partitions) + ']</span>' : '') +
              (brief ? '<div class="muted" style="font-size:11px">' + esc(brief) + '</div>' : '') +
            '</td>' +
            '<td class="mono">' + esc(r.device || '—') + '</td>' +
            '<td><span class="badge ' + (ok ? 'ok' : 'bad') + '">' + (ok ? '成功' : '失败') + '</span>' +
              (Number(r.has_log) === 1
                ? ' <button class="btn sm ghost" data-act="af.log" data-id="' + Number(r.id) + '">日志</button>'
                : '') +
            '</td>' +
            '<td class="muted nowrap">' + esc(dur) + '</td>' +
            '</tr>';
        }).join('') + '</tbody></table></div>' +
        (Number(j.total) > rows.length
          ? '<div style="padding:10px 16px" class="muted">共 ' + esc(String(j.total)) + ' 条，显示最近 ' + rows.length + ' 条</div>'
          : '');
    }, function (e) {
      box.innerHTML = empty('加载失败', e.message, 'alert');
    });
  }

  function adminUsersRender() {
    var admin = myRank() >= 2;
    var roleSel = admin
      ? '<select class="select" id="usrRoleSel" data-change="au.filter" style="width:130px">' +
          '<option value="">全部角色</option><option value="user">普通用户</option>' +
          '<option value="subscriber">订阅用户</option>' +
          '<option value="admin">管理员</option><option value="developer">开发者</option></select>'
      : '';

    el.inner.innerHTML =
      pageHead({
        title: '用户',
        sub: '账号状态与角色。同级或更高等级的账号只读，只有开发者能管理全部。',
        actions:
          '<button class="btn sm ghost" data-act="au.refresh">' + icon('refresh', 13) + '刷新</button>' +
          '<button class="btn sm solid" data-act="au.add">' + icon('plus', 13) + '新增用户</button>'
      }) +
      card({
        title: '用户管理',
        flush: true,
        body:
          '<div style="padding:12px 16px 0"><div class="toolbar">' +
            '<input class="input grow" id="usrSearch" placeholder="搜索用户名 / 邮箱 / ID…" data-input="au.filter">' +
            '<select class="select" id="usrStatusSel" data-change="au.filter" style="width:160px">' +
              '<option value="">全部状态</option><option value="active">正常</option>' +
              '<option value="banned-env">环境检测封禁</option><option value="banned-manual">管理员封禁</option>' +
              '<option value="disabled">禁用</option></select>' +
            roleSel +
          '</div></div>' +
          '<div id="admUsers">' + loading() + '</div>'
      }) +
      (admin
        ? '<div class="mt-16">' + card({
            title: '反馈管理 <span class="badge" id="admFbOpen" style="margin-left:6px"></span>',
            actions: '<button class="btn sm ghost" data-act="fb.reload">' + icon('refresh', 13) + '刷新</button>',
            flush: true,
            body: '<div id="admFb">' + loading() + '</div>'
          }) + '</div>'
        : '') +
      (admin
        ? '<div class="mt-16">' + card({
            title: '登录日志',
            desc: '最近 100 条登录记录（含失败）。登录 IP 仅开发者可见。',
            actions: '<button class="btn sm ghost" data-act="logs.refresh">' + icon('refresh', 13) + '刷新</button>',
            flush: true,
            body: '<div id="admLogs">' + loading() + '</div>'
          }) + '</div>'
        : '');

    loadUsers();
    if (admin) loadAdminFeedback();
    if (admin) loadAdminLogs();
  }

  act('au.refresh', function () { loadUsers(); });
  act('au.filter', function () { renderUsers(); });

  /* 刷机记录：刷新与筛选 */
  act('af.refresh', function () { loadFlashStats(); loadFlashRecords(); });
  var afTimer = null;
  act('af.filter', function () {
    flashFilter.username = (document.getElementById('afUser') || {}).value || '';
    flashFilter.device = (document.getElementById('afDevice') || {}).value || '';
    flashFilter.operation = (document.getElementById('afOp') || {}).value || '';
    flashFilter.success = (document.getElementById('afOk') || {}).value || '';
    /* 输入框每敲一个字都会触发 input 事件；不防抖会连发请求（并让表格闪烁）。 */
    if (afTimer) clearTimeout(afTimer);
    afTimer = setTimeout(function () { loadFlashRecords(); }, 250);
  });
  act('au.add', function () { openAddUser(); });
  act('au.manage', function (b) { openUserModal(b.dataset.id); });
  act('au.sub', function (b) {
    var u = USERS.filter(function (x) { return Number(x.id) === Number(b.dataset.id); })[0];
    devSubOpen(u ? u.id : b.dataset.id, u ? u.username : ('#' + b.dataset.id));
  });

  act('au.kick', function (b) {
    var u = USERS.filter(function (x) { return Number(x.id) === Number(b.dataset.id); })[0];
    var name = u ? u.username : '#' + b.dataset.id;
    var hint = u && u.online ? ''
      : '\n\n（该账号当前显示为离线，可能是客户端没在运行；被踢状态仍会在下次请求时生效）';
    return confirmDialog({
      title: '强制下线',
      message: '强制下线「' + name + '」？\n\n该账号所有已登录客户端会在下一次请求时退出登录（约 30 秒内）。' +
        '用户重新登录后即可继续使用。' + hint,
      okText: '强制下线',
      danger: true
    }).then(function (ok) {
      if (!ok) return;
      return api('/users/' + b.dataset.id + '/kick', 'POST', {}).then(function (j) {
        toast(j.message || '已强制下线', 'ok');
        loadUsers();
      }, function (e) { toast(e.message, 'err'); });
    });
  });

  act('au.unban', function (b) {
    var u = USERS.filter(function (x) { return Number(x.id) === Number(b.dataset.id); })[0];
    var name = u ? u.username : '#' + b.dataset.id;
    return confirmDialog({
      title: '解除环境检测封禁',
      message: '解除「' + name + '」的环境检测封禁？\n\n该账号可以立即重新登录。' +
        '只解除时限封禁，不影响管理员手工永久封禁。',
      okText: '解封'
    }).then(function (ok) {
      if (!ok) return;
      return api('/admin/users/' + b.dataset.id + '/unban', 'POST', {}).then(function (j) {
        toast(j.message || '已解封', 'ok');
        loadUsers();
      }, function (e) { toast(e.message, 'err'); });
    });
  });

  act('au.del', function (b) {
    return confirmDialog({
      title: '删除用户',
      message: '确定删除用户 #' + b.dataset.id + '？其密钥与数据将一并删除，不可恢复。',
      okText: '删除',
      danger: true
    }).then(function (ok) {
      if (!ok) return;
      return api('/users/' + b.dataset.id, 'DELETE').then(function (j) {
        toast(j.message || '已删除', 'ok');
        loadUsers();
      }, function (e) { toast(e.message, 'err'); });
    });
  });

  act('um.saveBasic', function (btn) {
    if (!MODAL_USER) return;
    var body = {};
    var nameEl = document.getElementById('muName');
    var mailEl = document.getElementById('muEmail');
    var un = nameEl ? nameEl.value.trim() : '';
    var em = mailEl ? mailEl.value.trim() : '';
    if (un) body.username = un;
    if (em) body.email = em;
    if (!Object.keys(body).length) { toast('没有需要保存的修改', 'err'); return; }
    busy(btn, true, '保存中…');
    return api('/users/' + MODAL_USER.id, 'PUT', body).then(function (j) {
      toast(j.message || '已保存', 'ok');
      return refreshUserModal();
    }, function (e) {
      toast(e.message, 'err');
      busy(btn, false, '保存');
    });
  });

  act('um.saveRole', function (btn) {
    if (!MODAL_USER) return;
    var roleEl = document.getElementById('muRole');
    var statusEl = document.getElementById('muStatus');
    busy(btn, true, '应用中…');
    return api('/users/' + MODAL_USER.id, 'PUT', {
      role: roleEl ? roleEl.value : 'user',
      status: statusEl ? statusEl.value : 'active'
    }).then(function (j) {
      toast(j.message || '已应用', 'ok');
      return refreshUserModal();
    }, function (e) {
      toast(e.message, 'err');
      busy(btn, false, '应用');
    });
  });

  act('um.changeId', function (btn) {
    if (!MODAL_USER) return;
    var idEl = document.getElementById('muNewId');
    var nid = parseInt(idEl ? idEl.value : '', 10);
    if (!nid) { toast('请输入新 ID', 'err'); return; }
    busy(btn, true, '修改中…');
    return api('/users/' + MODAL_USER.id + '/change-id', 'PUT', { newId: nid }).then(function (j) {
      toast(j.message || '已修改', 'ok');
      MODAL_USER = null;
      if (userModalApi) { userModalApi.close(); userModalApi = null; }
      loadUsers();
    }, function (e) {
      toast(e.message, 'err');
      busy(btn, false, '修改 ID');
    });
  });

  act('um.resetPwd', function (btn) {
    if (!MODAL_USER) return;
    var pwEl = document.getElementById('muNewPwd');
    var np = pwEl ? pwEl.value : '';
    if (!np || np.length < 6) { toast('密码至少 6 位', 'err'); return; }
    busy(btn, true, '重置中…');
    return api('/users/' + MODAL_USER.id + '/reset-password', 'POST', { newPassword: np })
      .then(function (j) {
        toast(j.message || '已重置', 'ok');
        if (pwEl) pwEl.value = '';
      }, function (e) {
        toast(e.message, 'err');
      }).then(function () {
        busy(btn, false, '重置密码');
      });
  });

  act('fb.save', function (b) {
    var id = b.dataset.id;
    var stEl = document.getElementById('fs-' + id);
    var rpEl = document.getElementById('fr-' + id);
    return api('/feedback/' + id, 'PUT', {
      status: stEl ? stEl.value : 'open',
      reply: rpEl ? rpEl.value : ''
    }).then(function (j) {
      toast(j.message || '已保存', 'ok');
      loadAdminFeedback();
    }, function (e) { toast(e.message, 'err'); });
  });

  act('fb.del', function (b) {
    return confirmDialog({
      title: '删除反馈',
      message: '确定删除这条反馈？删除后用户也看不到。',
      okText: '删除',
      danger: true
    }).then(function (ok) {
      if (!ok) return;
      return api('/feedback/' + b.dataset.id, 'DELETE').then(function (j) {
        toast(j.message || '已删除', 'ok');
        loadAdminFeedback();
      }, function (e) { toast(e.message, 'err'); });
    });
  });

  act('logs.refresh', function () { loadAdminLogs(); });

  /* ══════════════════════════════════════════════════════════════════════════
     §16  视图 · 管理：安全（只管检测）
     ══════════════════════════════════════════════════════════════════════════ */

  /* 「配置类」信号：服务端不单独封禁它们（见 evaluateEnvSignal 的 MID_NEEDS_COMPANY），
     必须配合硬信号才计数。列表里标出来，省得看到一条 MID 就以为「这人被封了」。 */
  var MID_NEEDS_COMPANY = ['known_tool', 'proxy_intercept'];

  function loadSecSettings() {
    return api('/admin/settings').then(function (j) {
      var d = j.data || {};
      var setVal = function (id, v) { var n = document.getElementById(id); if (n) n.value = v; };
      var tg = document.getElementById('tgEnvBan');
      if (tg) tg.classList.toggle('on', d.env_auto_ban_enabled === '1');
      setVal('envHighDays', d.env_ban_high_days || '7');
      setVal('envMidDays', d.env_ban_mid_days || '3');
      setVal('envMidThr', d.env_mid_strike_threshold || '3');
      setVal('envMultiThr', d.env_multi_instance_threshold || '3');
      setVal('envBreaker', d.env_breaker_accounts || '5');
      setVal('envBanIp', d.env_ban_ip_hours || '6');
      setVal('devAlertMail', d.dev_alert_email || '');
    }, function (e) {
      toast(e.message, 'err');
    });
  }

  function renderEnvReports() {
    var box = document.getElementById('envReports');
    if (!box) return;
    var searchEl = document.getElementById('envRepSearch');
    var q = (searchEl ? searchEl.value : '').trim().toLowerCase();
    var list = (state.envReports || []).filter(function (r) {
      if (state.envLevel && (r.level || '') !== state.envLevel) return false;
      if (q) {
        var hay = ((r.username || '') + ' ' + (r.signal || '') + ' ' +
          (ENV_SIGNAL_CN[r.signal] || '') + ' ' + (r.ip || '') + ' ' + (r.detail || '')).toLowerCase();
        if (hay.indexOf(q) < 0) return false;
      }
      return true;
    });
    if (!list.length) {
      box.innerHTML = empty(
        (state.envReports || []).length ? '没有符合筛选条件的告警' : '暂无环境告警', '', 'shieldCheck');
      return;
    }
    var LV = { high: 'bad', mid: 'warn', low: '' };
    box.innerHTML = list.map(function (r) {
      return '<div class="item">' +
        '<div class="item-h"><b>' + esc(r.username || '—') + '</b>' +
          '<span class="badge ' + (LV[r.level] || '') + '">' + esc(String(r.level || '').toUpperCase()) + '</span>' +
          '<span class="small muted">' + esc(ENV_SIGNAL_CN[r.signal] || r.signal || '') + '</span>' +
          (MID_NEEDS_COMPANY.indexOf(r.signal) >= 0
            ? '<span class="badge" title="单独出现只记录，需配合硬信号才计入封禁">不单独封禁</span>' : '') +
          '<span class="sp"></span><span class="item-meta">' + esc(fmtDate(r.created_at)) + '</span></div>' +
        '<div class="item-b">' + esc(r.detail || '') + '</div>' +
        '<div class="item-foot">build ' + esc(r.build || '—') + ' · ' + esc(r.ip || '—') + '</div>' +
      '</div>';
    }).join('');
  }

  function loadEnvReports() {
    if (myRank() < 3) return Promise.resolve();
    var box = document.getElementById('envReports');
    if (!box) return Promise.resolve();
    box.innerHTML = loading();
    return api('/admin/env-reports?limit=100').then(function (j) {
      var st = document.getElementById('envAutoBanState');
      if (st) {
        st.textContent = j.autoBanEnabled ? '自动封禁：开' : '自动封禁：关（已止血）';
        st.className = 'small ' + (j.autoBanEnabled ? 'muted' : '');
      }
      state.envReports = j.data || [];
      renderEnvReports();
    }, function (e) {
      box.innerHTML = empty('加载失败', e.message, 'alert');
    });
  }

  var logModalApi = null;

  function syncClientLogSelection() {
    var boxes = document.querySelectorAll('#clientLogs .cl-chk');
    var checked = 0;
    for (var i = 0; i < boxes.length; i++) {
      if (boxes[i].checked) checked++;
      var item = boxes[i].closest('.cl-item');
      if (item) item.classList.toggle('is-selected', boxes[i].checked);
    }
    var all = document.getElementById('clAll');
    if (all) {
      all.checked = boxes.length > 0 && checked === boxes.length;
      all.indeterminate = checked > 0 && checked < boxes.length;
      all.disabled = boxes.length === 0;
    }
    var label = document.getElementById('clSelCount');
    if (label) label.textContent = checked
      ? '已选 ' + checked + ' 份'
      : '可勾选多份后一次删除';
    var del = document.getElementById('clDelSel');
    if (del) {
      del.disabled = checked === 0;
      del.textContent = checked ? '删除所选（' + checked + '）' : '删除所选';
    }
  }

  function renderClientLogs() {
    var box = document.getElementById('clientLogs');
    if (!box) return;
    var searchEl = document.getElementById('clSearch');
    var q = (searchEl ? searchEl.value : '').trim().toLowerCase();
    var list = (state.clientLogs || []).filter(function (r) {
      if (!q) return true;
      return ((r.username || '') + ' ' + (r.build || '') + ' ' + (r.note || '') + ' ' + (r.ip || '') + ' ' + (r.analysis_summary || ''))
        .toLowerCase().indexOf(q) >= 0;
    });
    var count = document.getElementById('clCount');
    if (count) {
      var nw = (state.clientLogs || []).filter(function (r) { return r.status === 'new'; }).length;
      count.textContent = '共 ' + (state.clientLogs || []).length + ' 份' +
        (nw ? '（' + nw + ' 份未看）' : '') + ' · 保留 ' + state.retention + ' 天';
    }
    if (!list.length) {
      box.innerHTML = empty(
        (state.clientLogs || []).length ? '没有符合筛选条件的日志' : '还没有用户上传日志', '', 'file');
      return;
    }
    var bulk =
      '<div class="cl-bulk">' +
        '<label class="cl-pickall"><input type="checkbox" id="clAll" data-change="sec.logPickAll">' +
          ' 全选当前列表（' + list.length + '）</label>' +
        '<span class="small muted" id="clSelCount">可勾选多份后一次删除</span>' +
        '<span class="sp"></span>' +
        '<button class="btn sm danger" id="clDelSel" data-act="sec.logDelSelected" disabled>删除所选</button>' +
      '</div>';
    box.innerHTML = bulk + list.map(function (r) {
      var id = Number(r.id);
      return '<div class="item cl-item">' +
        '<div class="item-h"><label class="cl-pick" title="选择日志 #' + id + '">' +
            '<input type="checkbox" class="cl-chk" data-id="' + id +
              '" data-change="sec.logPick" aria-label="选择日志 #' + id + '"></label>' +
          '<b>#' + id + ' ' + esc(r.username || '—') + '</b>' +
          (r.status === 'new' ? '<span class="badge info">NEW</span>' : '') +
          '<span class="badge">' + esc(r.build || '未知版本') + '</span>' +
          '<span class="small muted">' + fmtSize(r.size) + '</span>' +
          '<span class="sp"></span><span class="item-meta">' + esc(fmtDate(r.created_at)) + '</span></div>' +
        (r.note
          ? '<div class="item-b">' + esc(r.note) + '</div>'
          : '<div class="item-b muted">（用户未填写问题描述）</div>') +
        (function () {
          var lv = r.analysis_level || '';
          var c = lv === 'error' ? '#ef4444' : lv === 'warn' ? '#f59e0b' : lv === 'ok' ? '#16a34a' : '#64748b';
          if (!r.analysis_summary) {
            return '<div class="item-b small muted">🧠 智能分析：打开「查看」时自动生成</div>';
          }
          return '<div class="item-b" style="background:' + c + '12;border-left:3px solid ' + c +
            ';padding:6px 10px;border-radius:6px;margin-top:6px">' +
            '<b style="color:' + c + ';font-size:12px">🧠 智能分析</b> ' +
            '<span class="small">' + esc(r.analysis_summary) + '</span></div>';
        })() +
        '<div class="item-foot">来源 IP ' + esc(r.ip || '—') + '</div>' +
        '<div class="item-actions">' +
          '<button class="btn sm" data-act="sec.logView" data-id="' + Number(r.id) + '">查看</button>' +
          '<button class="btn sm ghost" data-act="sec.logDownload" data-id="' + Number(r.id) + '">下载</button>' +
          '<button class="btn sm danger" data-act="sec.logDel" data-id="' + Number(r.id) + '">删除</button>' +
        '</div>' +
      '</div>';
    }).join('');
    syncClientLogSelection();
  }

  function loadClientLogs() {
    if (myRank() < 3) return Promise.resolve();
    var box = document.getElementById('clientLogs');
    if (!box) return Promise.resolve();
    box.innerHTML = loading();
    return api('/admin/client-logs?limit=500').then(function (j) {
      state.clientLogs = j.data || [];
      state.retention = j.retentionDays || 30;
      var ret = document.getElementById('clRetention');
      if (ret) ret.value = state.retention;
      renderClientLogs();
    }, function (e) {
      box.innerHTML = empty('加载失败', e.message, 'alert');
    });
  }

  /* 2026-12-31 日志「智能分析」面板：服务端 analyzeClientLog 的结构化诊断结果。 */
  function renderClientLogAnalysis(a) {
    if (!a) {
      return '<div class="sec"><div class="t">🧠 智能分析</div>' +
        '<div class="muted small">这份日志暂未生成分析（文件可能为空或损坏）。</div></div>';
    }
    var sev = a.severity || 'ok';
    var color = sev === 'error' ? '#ef4444' : sev === 'warn' ? '#f59e0b' : '#16a34a';
    var bg = sev === 'error' ? 'rgba(239,68,68,.06)' : sev === 'warn' ? 'rgba(245,158,11,.07)' : 'rgba(34,197,94,.07)';
    var label = sev === 'error' ? '发现错误' : sev === 'warn' ? '发现警告' : '未见明显错误';
    var st = a.stats || {};
    var chips = [
      (st.files || 0) + ' 个文件',
      (st.lines || 0) + ' 行',
      (st.sessions || 0) + ' 段会话',
      'ERROR ' + (st.errors || 0),
      'WARN ' + (st.warns || 0),
      st.durationText ? '跨度 ' + st.durationText : '',
      st.firstTime ? (st.firstTime + ' ~ ' + st.lastTime) : ''
    ].filter(Boolean);
    var issues = (a.issues || []);
    var issuesHtml = issues.length ? issues.map(function (it) {
      var ic = it.severity === 'error' ? '#ef4444' : '#f59e0b';
      return '<div style="border:1px solid ' + ic + '44;border-radius:10px;padding:10px 12px;margin-bottom:8px;background:#fff">' +
        '<div style="display:flex;gap:8px;align-items:center;flex-wrap:wrap">' +
          '<span style="background:' + ic + ';color:#fff;border-radius:6px;padding:1px 7px;font-size:11px;font-weight:700">' +
            (it.severity === 'error' ? 'ERROR' : 'WARN') + '</span>' +
          '<b>' + esc(it.title) + '</b>' +
          '<span class="badge">× ' + Number(it.count || 0) + '</span>' +
          (it.lastTime ? '<span class="small muted">最近：' + esc(String(it.lastTime).replace('T', ' ')) + '</span>' : '') +
          (it.known ? '' : '<span class="badge warn">未归入已知类型</span>') +
        '</div>' +
        '<div class="small" style="margin-top:6px;font-family:ui-monospace,Consolas,monospace;background:#f8fafc;border-radius:6px;padding:6px 8px;white-space:pre-wrap;word-break:break-all">' + esc(it.sample || '') + '</div>' +
        '<div class="small" style="margin-top:6px;line-height:1.65;color:#334155">💡 ' + esc(it.advice || '') + '</div>' +
      '</div>';
    }).join('') : '<div class="small" style="color:#16a34a">✅ 没有聚类到错误或警告。</div>';
    var tl = (a.timeline || []);
    var tlHtml = tl.length ? '<div style="margin-top:4px">' + tl.map(function (t) {
      var lv = String(t.level || 'INFO').toUpperCase();
      var lc = lv === 'ERROR' ? '#ef4444' : lv === 'WARN' ? '#f59e0b' : lv === 'OK' ? '#16a34a' : lv === 'SESSION' ? '#6366f1' : '#64748b';
      return '<div class="small" style="display:flex;gap:8px;padding:2px 0;border-bottom:1px dashed #e2e8f0">' +
        '<span class="muted" style="white-space:nowrap;font-family:ui-monospace,Consolas,monospace;flex:0 0 auto">' +
          esc(t.time ? String(t.time).replace('T', ' ').slice(5, 19) : '—') + '</span>' +
        '<span style="color:' + lc + ';font-weight:700;flex:0 0 56px">' + esc(lv) + '</span>' +
        '<span style="word-break:break-all">' + esc(t.text || '') + '</span></div>';
    }).join('') + '</div>' : '<div class="small muted">未捕获到关键事件。</div>';
    var dev = (a.device || []);
    var devHtml = dev.length ? '<div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:4px">' + dev.map(function (d) {
      return '<span class="badge" style="font-weight:500;padding:3px 8px"><span class="muted">' + esc(d.label) + '：</span>' + esc(d.value) + '</span>';
    }).join('') + '</div>' : '';
    return '<div class="sec" style="border:1px solid ' + color + '55;background:' + bg + ';border-radius:14px;padding:14px 16px">' +
      '<div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">' +
        '<span style="background:' + color + ';color:#fff;border-radius:999px;padding:3px 12px;font-weight:700;font-size:12px">🧠 智能分析 · ' + label + '</span>' +
        '<span class="small muted">规则 ' + esc((a.meta && a.meta.ruleVersion) || '-') + '</span>' +
      '</div>' +
      '<div style="font-size:15px;font-weight:700;margin:9px 0 5px;line-height:1.55">' + esc(a.headline || '') + '</div>' +
      '<div class="small muted" style="line-height:1.9">' + chips.map(function (c) { return '<span style="margin-right:10px">' + esc(c) + '</span>'; }).join('') + '</div>' +
      '<div style="margin-top:12px"><div style="font-weight:600;font-size:13px;margin-bottom:6px">🔍 问题归类与排查建议（' + issues.length + ' 类）</div>' + issuesHtml + '</div>' +
      '<div style="margin-top:12px"><div style="font-weight:600;font-size:13px;margin-bottom:4px">🕒 关键时刻（最后 ' + tl.length + ' 条）</div>' + tlHtml + '</div>' +
      (devHtml ? '<div style="margin-top:12px"><div style="font-weight:600;font-size:13px">📟 设备与环境线索</div>' + devHtml + '</div>' : '') +
    '</div>';
  }

  function viewClientLog(id) {
    var m = openModal({ title: '日志详情 #' + id, width: 'wide', body: loading() });
    logModalApi = m;
    return api('/admin/client-logs/' + id).then(function (j) {
      var d = j.data || {};
      var meta = d.meta || {};
      var analysisHtml = renderClientLogAnalysis(d.analysis);
      var kv = [
        ['上传账号', (d.username || '—') + (meta.loggedIn === false ? '（未登录）' : '')],
        ['客户端版本', d.build || meta.clientVersion || '—'],
        ['EDL 引擎', meta.engineVersion || '—'],
        ['操作系统', meta.os || '—'],
        ['架构 / Qt', (meta.arch || '—') + ' · Qt ' + (meta.qt || '—')],
        ['实例标识', meta.instanceId || '—'],
        ['来源 IP', d.ip || '—'],
        ['上传时间', fmtDate(d.createdAt)]
      ];
      var files = d.files || [];
      m.body.innerHTML =
        analysisHtml +
        '<div class="sec"><div class="t">上传信息</div><dl class="kv">' +
          kv.map(function (p) {
            return '<dt>' + esc(p[0]) + '</dt><dd>' + esc(p[1]) + '</dd>';
          }).join('') +
        '</dl></div>' +
        (d.note
          ? '<div class="sec"><div class="t">用户的问题描述</div><div class="item-b">' + esc(d.note) + '</div></div>'
          : '') +
        '<div class="sec"><div class="t">日志文件（' + files.length + '）</div>' +
          (files.length ? files.map(function (f) {
            /* 2026-12-22：展示完整日志（不再限 260px 高，也不在服务端按 512KB 当二进制隐藏），
               预区域改为 68vh 内部滚动，管理员能直接从头看到尾；需要归档仍可下载原始包。 */
            var lineCount = f.binary ? 0 : String(f.text || '').split('\n').length;
            return '<div style="margin-bottom:10px">' +
              '<div class="small muted" style="margin-bottom:4px">' + esc(f.name) + ' · ' + fmtSize(f.size) +
                (f.binary ? ' · <b>二进制内容，请下载查看</b>' : ' · 共 ' + lineCount + ' 行（完整内容）') + '</div>' +
              (f.binary ? '' : '<pre class="code-block" style="max-height:68vh">' +
                esc(f.text || '（空）') + '</pre>') +
            '</div>';
          }).join('') : '<div class="muted small">没有可预览的文件。</div>') +
        '</div>' +
        '<div class="row"><button class="btn" data-act="sec.logDownload" data-id="' + Number(id) +
          '">下载原始包</button>' +
          '<button class="btn danger" data-act="sec.logDel" data-id="' + Number(id) + '">删除这份日志</button></div>';
      /* 打开详情即已读（服务端把 new 置 viewed）→ 本地也同步，NEW 徽标立刻消失；
         同时把详情返回的智能分析摘要回填列表，旧日志不用再次打开也能看到摘要。 */
      var row = (state.clientLogs || []).filter(function (r) { return Number(r.id) === Number(id); })[0];
      if (row) {
        var changed = false;
        if (row.status === 'new') { row.status = 'viewed'; changed = true; }
        if (d.analysis && d.analysis.summary) {
          row.analysis_summary = d.analysis.summary;
          row.analysis_level = d.analysis.severity || '';
          changed = true;
        }
        if (changed) renderClientLogs();
      }
    }, function (e) {
      m.body.innerHTML = empty('加载失败', e.message, 'alert');
    });
  }

  function downloadClientLog(id) {
    return apiBlob('/admin/client-logs/' + id + '/download').then(function (blob) {
      var a = document.createElement('a');
      a.href = URL.createObjectURL(blob);
      a.download = 'kunclient-log-' + id + '.json';
      document.body.appendChild(a);
      a.click();
      a.remove();
      setTimeout(function () { URL.revokeObjectURL(a.href); }, 5000);
    }, function (e) {
      toast('下载失败：' + (e.message || e), 'err');
    });
  }

  function adminSecurityRender() {
    var dev = myRank() >= 3;
    var numRow = function (label, id, key, hint) {
      return '<div class="field"><label for="' + id + '">' + label + '</label>' +
        '<div class="row nowrap"><input class="input" id="' + id + '" type="number" min="1" style="width:110px">' +
          '<button class="btn" data-act="sec.saveNum" data-key="' + key + '" data-input="' + id +
          '" data-label="' + esc(label) + '">保存</button></div>' +
        (hint ? '<div class="hint">' + hint + '</div>' : '') +
      '</div>';
    };

    el.inner.innerHTML =
      pageHead({
        title: '安全',
        sub: '这一页只管检测：环境检测阈值、告警流水、客户端日志。' +
          '封禁处置（账号 / IP / 自动记录 / 申诉 / 通知邮件）都在「封禁中心」。阈值改动即时生效，不需要发版。',
        actions: '<button class="btn sm ghost" data-act="sec.reload">' + icon('refresh', 13) + '刷新</button>'
      }) +
      card({
        title: '环境检测与自动封禁',
        desc: '客户端<b>启动即检测</b>抓包 / 中间人 / 逆向工具，按信号强度分级处置。' +
          '误伤集中爆发时先关总开关止血。所有阈值改动即时生效，不需要发版。',
        body:
          switchRow('自动封禁总开关', '关闭后只记录流水、一律不自动封禁（紧急刹车）', false,
            'sec.toggle', 'data-key="env_auto_ban_enabled" id="tgEnvBan"') +
          '<div class="hr"></div>' +
          '<div class="grid-form">' +
            numRow('HIGH / 中间人组合：封号天数', 'envHighDays', 'env_ban_high_days',
              '多开按 MID 天数封（账号共享 ≠ 客户端被改）') +
            numRow('MID 累积命中：封号天数', 'envMidDays', 'env_ban_mid_days',
              '90 天内重复违规自动 ×2 / ×3，封顶 30 天') +
            numRow('MID 累积阈值（同一自然日几次）', 'envMidThr', 'env_mid_strike_threshold',
              '「配置类」信号（逆向工具 / 系统代理）单独出现不计入') +
            numRow('多开阈值（60 秒内几个实例）', 'envMultiThr', 'env_multi_instance_threshold', '') +
            numRow('熔断账号数（1 小时内）', 'envBreaker', 'env_breaker_accounts',
              '同一版本出现这么多账号异常 → 暂停自动封禁') +
            numRow('未登录违规：封 IP 小时数', 'envBanIp', 'env_ban_ip_hours',
              '0 = 不封。只对「服务端自证 / 客户端被改 / 中间人组合」生效，单条抓包或逆向工具只记录') +
          '</div>' +
          '<div class="field mt-12 mb-0"><label for="devAlertMail">环境告警收件邮箱 ' +
            '<span class="opt">留空 = 用管理员邮箱</span></label>' +
            '<div class="row nowrap"><input class="input" id="devAlertMail" placeholder="dev@example.com" style="max-width:300px">' +
              '<button class="btn" data-act="sec.saveAlert">保存告警邮箱</button></div>' +
            '<div class="hint">未登录客户端命中「服务端自证 / 客户端被改 / 中间人组合」时，' +
            '按来源 IP 封禁并向该邮箱发送告警（含 IP、信号、详情、时间）。同一 IP 在封禁期内不重复发信。</div></div>'
      }) +
      (dev
        ? '<div class="mt-16">' + card({
            title: '环境告警流水 <span class="badge warn" style="margin-left:6px">仅开发者</span>',
            desc: '自动封禁按信号强度分级：弱信号只记录；中信号按日累积到阈值才封；强信号直接封。' +
              '<b>「配置类」信号（逆向工具进程 / 系统代理指向本机）单独出现不封号</b>，' +
              '必须配合硬信号（Hook / 注入 / 完整性 / 抓包工具）才计数 —— 这两条是刷机用户的常态。' +
              '误伤暴涨时，回到上方关掉自动封禁总开关止血。封禁结果在「封禁中心」。',
            actions: '<span class="small muted" id="envAutoBanState"></span>' +
              '<button class="btn sm ghost" data-act="sec.envReload">' + icon('refresh', 13) + '刷新</button>',
            body:
              '<div class="toolbar">' +
                '<input class="input grow" id="envRepSearch" placeholder="搜索账号 / 信号 / IP…" data-input="sec.envSearch">' +
                '<div class="chips" id="envRepChips">' +
                  '<button class="chip on" data-act="sec.envLevel" data-lv="">全部</button>' +
                  '<button class="chip" data-act="sec.envLevel" data-lv="high">HIGH</button>' +
                  '<button class="chip" data-act="sec.envLevel" data-lv="mid">MID</button>' +
                  '<button class="chip" data-act="sec.envLevel" data-lv="low">LOW</button>' +
                '</div>' +
              '</div>' +
              '<div id="envReports">' + loading() + '</div>'
          }) + '</div>' +
          '<div class="mt-16">' + card({
            title: '客户端日志上传 <span class="badge warn" style="margin-left:6px">仅开发者</span>',
            desc: '用户在客户端「设置 → 诊断与日志」主动上传的日志包。内容 = 日志 + 版本/系统环境 + ' +
              '上传者账号；<b>不采集密码、设备序列号等敏感信息</b>。同一账号再次上传会自动<b>归并到同一份日志包</b>' +
              '（同名文件覆盖、新文件追加），列表里一个账号只保留一条；上传后自动<b>智能分析</b>：' +
              '错误聚类、关键操作轨迹、设备线索与排查建议，列表直接显示摘要，点「查看」看完整诊断。',
            body:
              '<div class="toolbar">' +
                '<label class="small muted">保留天数</label>' +
                '<input class="input" id="clRetention" type="number" min="1" max="3650" value="30" style="width:100px">' +
                '<button class="btn sm" data-act="sec.saveRetention">保存</button>' +
                '<span class="sp"></span>' +
                '<span class="small muted" id="clCount"></span>' +
              '</div>' +
              '<div class="toolbar">' +
                '<input class="input grow" id="clSearch" placeholder="搜索账号 / 版本 / 描述…" data-input="sec.logSearch">' +
                '<button class="btn sm ghost" data-act="sec.logsReload">' + icon('refresh', 13) + '刷新</button>' +
              '</div>' +
              '<div id="clientLogs">' + loading() + '</div>'
          }) + '</div>' +
          '<div class="mt-16">' + card({
            title: '数据库整理 <span class="badge warn" style="margin-left:6px">仅开发者</span>',
            desc: '清理过期验证码 / 过期 IP 封禁 / 孤儿日志 / 超期环境记录，然后 <b>VACUUM 重建库文件</b>把删掉的空间真正还给磁盘。' +
              '注销账号留下的空闲页也靠它回收。默认每 24 小时自动跑一次。',
            actions: '<span class="small muted" id="dbSizeLabel"></span>' +
              '<button class="btn sm ghost" data-act="db.reload">' + icon('refresh', 13) + '刷新</button>',
            body:
              '<div id="dbStats">' + loading() + '</div>' +
              '<div class="hr"></div>' +
              '<div class="grid-form">' +
                numRow('自动整理间隔（小时）', 'dbInterval', 'maintenance_interval_hours', '1 ~ 720。改动即时生效，下一轮按新间隔。') +
                numRow('环境数据保留（天）', 'dbEnvDays', 'env_report_retention_days', '环境上报与自动封禁记录超过这个天数就清掉') +
              '</div>' +
              '<div class="row" style="margin-top:12px">' +
                '<button class="btn" data-act="db.saveCfg">保存设置</button>' +
                '<button class="btn ghost" data-act="db.sweepOnly">只清理不重建</button>' +
                '<button class="btn solid" data-act="db.run">立即整理</button>' +
              '</div>'
          }) + '</div>'
        : '<div class="mt-16"><div class="notice">环境告警流水、客户端日志与数据库整理<b>仅开发者可见</b>。' +
          '管理员可以调整上方阈值与自动封禁开关。</div></div>');

    loadSecSettings();
    if (dev) {
      loadEnvReports();
      loadClientLogs();
      loadDbMaintenance();
    }
  }

  act('sec.reload', function () {
    loadSecSettings();
    if (myRank() >= 3) { loadEnvReports(); loadClientLogs(); loadDbMaintenance(); }
  });

  /* ── 数据库整理（仅开发者）────────────────────────────────────────────── */
  function loadDbMaintenance() {
    var box = document.getElementById('dbStats');
    if (!box) return Promise.resolve();
    return api('/admin/maintenance').then(function (j) {
      var d = j.data || {};
      var db = d.db || {};
      var intervalEl = document.getElementById('dbInterval');
      var envEl = document.getElementById('dbEnvDays');
      if (intervalEl && !intervalEl.value) intervalEl.value = String(d.intervalHours || 24);
      if (envEl && !envEl.value) envEl.value = String(d.envReportRetentionDays || 90);
      var sizeEl = document.getElementById('dbSizeLabel');
      if (sizeEl) sizeEl.textContent = fmtSize(db.fileBytes) + (Number(db.freeBytes) ? ' · 可回收 ' + fmtSize(db.freeBytes) : '');
      box.innerHTML =
        '<div class="stats">' +
          statCell('库文件', fmtSize(db.fileBytes) || '—', { cls: 'mono' }) +
          statCell('可回收空间', Number(db.freeBytes) ? fmtSize(db.freeBytes) : '无', { cls: Number(db.freeBytes) ? 'bad' : 'sm' }) +
          statCell('页数 / 空闲页', (db.pageCount || 0) + ' / ' + (db.freePages || 0), { cls: 'mono' }) +
          statCell('自动整理', d.autoEnabled ? '开启 · 每 ' + (d.intervalHours || 24) + ' 小时' : '已关闭', { cls: 'sm' }) +
          statCell('上次整理', d.lastRunAt ? fmtDate(d.lastRunAt) : '尚未执行', { cls: 'sm' }) +
        '</div>';
    }, function (e) {
      box.innerHTML = '<div class="notice">读取失败：' + esc(e.message) + '</div>';
    });
  }

  act('db.reload', function () { loadDbMaintenance(); });

  act('db.saveCfg', function (btn) {
    var iv = parseInt(String((document.getElementById('dbInterval') || {}).value || ''), 10);
    var env = parseInt(String((document.getElementById('dbEnvDays') || {}).value || ''), 10);
    if (!(iv >= 1 && iv <= 720)) { toast('间隔需在 1 ~ 720 小时之间', 'err'); return; }
    if (!(env >= 1 && env <= 3650)) { toast('保留天数需在 1 ~ 3650 之间', 'err'); return; }
    busy(btn, true, '保存中…');
    return api('/admin/maintenance/settings', 'PUT', {
      intervalHours: iv, envReportRetentionDays: env
    }).then(function (j) {
      toast(j.message || '已保存', 'ok');
      loadDbMaintenance();
    }, function (e) {
      toast(e.message, 'err');
    }).then(function () { busy(btn, false, '保存设置'); });
  });

  function runMaintenance(compact, btn, label) {
    return confirmDialog({
      title: '数据库整理',
      message: compact
        ? '清理过期数据后重建库文件（VACUUM）。重建期间数据库会短暂加写锁，通常一两秒完成。继续？'
        : '只清理过期数据，不重建库文件（不会回收磁盘空间）。继续？',
      okText: '开始整理'
    }).then(function (ok) {
      if (!ok) return;
      busy(btn, true, '整理中…');
      return api('/admin/maintenance/run', 'POST', { compact: compact }).then(function (j) {
        var r = (j.data && j.data.report) || {};
        toast(j.message || '整理完成', 'ok');
        var bits = [];
        if (Number(r.expiredCodes)) bits.push('验证码 ' + r.expiredCodes);
        if (Number(r.expiredIpBans)) bits.push('过期IP封禁 ' + r.expiredIpBans);
        if (Number(r.orphanLoginLogs)) bits.push('孤儿登录日志 ' + r.orphanLoginLogs);
        if (Number(r.orphanUsageLogs)) bits.push('孤儿使用日志 ' + r.orphanUsageLogs);
        if (Number(r.staleEnvReports)) bits.push('环境上报 ' + r.staleEnvReports);
        if (Number(r.bytesFreed)) bits.push('回收 ' + fmtSize(r.bytesFreed));
        if (bits.length) toast('清理明细：' + bits.join('、'), '');
        loadDbMaintenance();
      }, function (e) {
        toast(e.message, 'err');
      }).then(function () { busy(btn, false, label); });
    });
  }

  act('db.run', function (btn) { return runMaintenance(true, btn, '立即整理'); });
  act('db.sweepOnly', function (btn) { return runMaintenance(false, btn, '只清理不重建'); });

  act('sec.toggle', function (b) {
    var on = !b.classList.contains('on');
    b.classList.toggle('on', on);
    b.setAttribute('aria-checked', on ? 'true' : 'false');
    var payload = {};
    payload[b.dataset.key] = on ? '1' : '0';
    return api('/admin/settings', 'PUT', payload).then(function (j) {
      toast(j.message || '已保存', 'ok');
    }, function (e) {
      b.classList.toggle('on', !on);
      toast(e.message, 'err');
    });
  });

  act('sec.saveNum', function (b) {
    var input = document.getElementById(b.dataset.input);
    var v = String((input && input.value) || '').trim();
    if (v !== '' && !/^\d+$/.test(v)) { toast('请输入非负整数', 'err'); return; }
    busy(b, true, '保存中…');
    var payload = {};
    payload[b.dataset.key] = v === '' ? '0' : v;
    return api('/admin/settings', 'PUT', payload).then(function () {
      toast((b.dataset.label || '设置') + '已保存：' + (v === '' ? 0 : v), 'ok');
    }, function (e) {
      toast(e.message, 'err');
    }).then(function () {
      busy(b, false, '保存');
    });
  });

  act('sec.saveAlert', function (b) {
    var mailEl = document.getElementById('devAlertMail');
    var v = String((mailEl && mailEl.value) || '').trim();
    if (v && !/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(v)) { toast('邮箱格式不正确', 'err'); return; }
    busy(b, true, '保存中…');
    return api('/admin/settings', 'PUT', { dev_alert_email: v }).then(function () {
      toast(v ? '告警邮箱已保存' : '已清空（将改用管理员邮箱）', 'ok');
    }, function (e) {
      toast(e.message, 'err');
    }).then(function () {
      busy(b, false, '保存告警邮箱');
    });
  });

  act('sec.saveRetention', function (b) {
    var retEl = document.getElementById('clRetention');
    var v = String((retEl && retEl.value) || '').trim();
    if (!/^\d+$/.test(v) || parseInt(v, 10) < 1) { toast('请输入正整数天数', 'err'); return; }
    busy(b, true, '保存中…');
    return api('/admin/settings', 'PUT', { client_log_retention_days: v }).then(function () {
      toast('日志保留天数已保存：' + v, 'ok');
      loadClientLogs();
    }, function (e) {
      toast(e.message, 'err');
    }).then(function () {
      busy(b, false, '保存');
    });
  });

  act('sec.envReload', function () { loadEnvReports(); });

  act('sec.envLevel', function (b) {
    state.envLevel = b.dataset.lv || '';
    var box = b.parentElement;
    if (box) {
      var chips = box.querySelectorAll('.chip');
      for (var i = 0; i < chips.length; i++) chips[i].classList.toggle('on', chips[i] === b);
    }
    renderEnvReports();
  });

  act('sec.envSearch', function () { renderEnvReports(); });
  act('sec.logsReload', function () { loadClientLogs(); });
  act('sec.logSearch', function () { renderClientLogs(); });
  act('sec.logPick', function () { syncClientLogSelection(); });
  act('sec.logPickAll', function (b) {
    var boxes = document.querySelectorAll('#clientLogs .cl-chk');
    for (var i = 0; i < boxes.length; i++) boxes[i].checked = !!b.checked;
    syncClientLogSelection();
  });
  act('sec.logView', function (b) { viewClientLog(b.dataset.id); });
  act('sec.logDownload', function (b) { downloadClientLog(b.dataset.id); });

  act('sec.logDelSelected', function (b) {
    var boxes = document.querySelectorAll('#clientLogs .cl-chk:checked');
    var ids = [];
    for (var i = 0; i < boxes.length; i++) {
      var id = Number(boxes[i].dataset.id);
      if (Number.isInteger(id) && id > 0 && ids.indexOf(id) < 0) ids.push(id);
    }
    if (!ids.length) { toast('请先勾选要删除的日志', 'err'); return; }
    return confirmDialog({
      title: '批量删除客户端日志',
      message: '确定删除选中的 ' + ids.length + ' 份日志？\n\n对应的日志文件与记录会一起删掉，不可恢复。',
      okText: '删除 ' + ids.length + ' 份',
      danger: true
    }).then(function (ok) {
      if (!ok) return;
      busy(b, true, '删除中…');
      return api('/admin/client-logs/batch-delete', 'POST', { ids: ids }).then(function (j) {
        toast(j.message || ('已删除 ' + ids.length + ' 份日志'), 'ok');
        return loadClientLogs();
      }, function (e) {
        toast(e.message, 'err');
      }).then(function () {
        busy(b, false, '删除所选');
      });
    });
  });

  act('sec.logDel', function (b) {
    return confirmDialog({
      title: '删除日志',
      message: '删除日志 #' + b.dataset.id + '？\n\n文件与记录会一起删掉，不可恢复。',
      okText: '删除',
      danger: true
    }).then(function (ok) {
      if (!ok) return;
      return api('/admin/client-logs/' + b.dataset.id, 'DELETE', {}).then(function (j) {
        toast(j.message || '已删除', 'ok');
        if (logModalApi) { logModalApi.close(); logModalApi = null; }
        loadClientLogs();
      }, function (e) { toast(e.message, 'err'); });
    });
  });

  /* ══════════════════════════════════════════════════════════════════════════
     §17  视图 · 管理：封禁中心（仅开发者）
     ══════════════════════════════════════════════════════════════════════════ */

  /* 封禁类型 → 徽标。manual = 管理员手动；high/mid = 环境检测自动封禁的级别。 */
  var BAN_TYPE = { manual: ['手动', 'warn'], high: ['自动 · HIGH', 'bad'], mid: ['自动 · MID', 'warn'] };
  var APPEAL_ST = {
    pending: ['待处理', 'warn'],
    approved: ['已通过', 'ok'],
    rejected: ['已驳回', '']
  };

  var SELF_IP = '';

  function daysLeftText(until) {
    if (!until) return '永久';
    var ms = new Date(until).getTime() - Date.now();
    if (!isFinite(ms) || ms <= 0) return '已到期';
    var d = Math.ceil(ms / 86400000);
    return d <= 1 ? '<1 天' : d + ' 天';
  }

  function banStatCell(key, label) {
    return '<div class="stat"><div class="k">' + esc(label) + '</div>' +
      '<div class="v" id="' + key + '">—</div></div>';
  }

  function renderBanAccounts() {
    var box = document.getElementById('bnAccounts');
    if (!box) return;
    var list = state.banAccounts || [];
    if (!list.length) {
      box.innerHTML = empty('当前没有被封禁的账号', '自动封禁与手动封禁都会出现在这里。', 'shieldCheck');
      return;
    }
    box.innerHTML = list.map(function (u) {
      var permanent = u.status === 'banned';
      var t = permanent ? ['永久停用', 'bad'] : (BAN_TYPE[u.ban_level] || ['临时限制', 'warn']);
      var auto90 = Number(u.auto90 || 0);
      return '<div class="item">' +
        '<div class="item-h"><b>' + esc(u.username || ('#' + u.id)) + '</b>' +
          '<span class="badge ' + t[1] + '">' + esc(t[0]) + '</span>' +
          (auto90 >= 2
            ? '<span class="badge warn" title="90 天内被自动封禁 ' + auto90 + ' 次，天数已按倍数升级">90 天 ' +
              auto90 + ' 次</span>' : '') +
          '<span class="sp"></span>' +
          '<span class="item-meta">' + (permanent ? '需在用户管理解除' : '剩余 ' + daysLeftText(u.banned_until)) +
          '</span></div>' +
        '<div class="item-b">' + esc(friendlySignalReason(u.ban_reason || '') || '—') + '</div>' +
        '<div class="item-foot">' + esc(u.email || '未填邮箱') +
          (permanent ? '' : ' · 到期 ' + esc(String(u.banned_until || '').slice(0, 10))) + '</div>' +
        '<div class="item-actions">' +
          (permanent
            ? '<span class="small muted">永久停用请到「用户管理 → 编辑 → 状态」处理</span>'
            : '<button class="btn sm" data-act="bn.unban" data-id="' + Number(u.id) +
              '" data-name="' + esc(u.username || '') + '">解除封禁</button>') +
        '</div>' +
      '</div>';
    }).join('');
  }

  function loadBanAccounts() {
    var box = document.getElementById('bnAccounts');
    if (!box) return Promise.resolve();
    box.innerHTML = loading();
    return api('/admin/bans/accounts?limit=200').then(function (j) {
      state.banAccounts = j.data || [];
      renderBanAccounts();
    }, function (e) {
      box.innerHTML = empty('加载失败', e.message, 'alert');
    });
  }

  function renderBannedIps() {
    var box = document.getElementById('bnIps');
    if (!box) return;
    var list = state.bannedIps || [];
    if (!list.length) {
      box.innerHTML = empty('当前没有封禁的 IP', '未登录客户端触发自动封禁时，默认封 6 小时。', 'shield');
      return;
    }
    box.innerHTML = '<div class="tbl-wrap"><table class="tbl compact"><thead><tr>' +
      '<th>IP</th><th>原因</th><th style="width:150px">封禁时间</th><th style="width:150px">到期</th>' +
      '<th style="width:90px"></th></tr></thead><tbody>' +
      list.map(function (b) {
        var until = b.permanent
          ? '<span class="badge bad">永久</span>'
          : (b.expired ? '<span class="badge">已失效</span>' : esc(fmtDate(b.expireAt)));
        return '<tr>' +
          '<td class="mono">' + esc(b.ip) +
            (b.ip === SELF_IP ? ' <span class="badge">本机</span>' : '') + '</td>' +
          '<td>' + (b.reason ? esc(friendlySignalReason(b.reason)) : '<span class="muted">—</span>') + '</td>' +
          '<td class="muted nowrap">' + esc(fmtDate(b.createdAt)) + '</td>' +
          '<td>' + until + '</td>' +
          '<td><div class="cell-actions"><button class="btn sm ghost" data-act="bn.ipDel" data-ip="' +
            esc(b.ip) + '">解封</button></div></td>' +
        '</tr>';
      }).join('') + '</tbody></table></div>';
  }

  function loadBannedIps() {
    var box = document.getElementById('bnIps');
    if (!box) return Promise.resolve();
    box.innerHTML = loading();
    return api('/admin/banned-ips').then(function (j) {
      SELF_IP = j.selfIp || '';
      state.bannedIps = j.data || [];
      renderBannedIps();
    }, function (e) {
      box.innerHTML = empty('读取失败', e.message, 'alert');
    });
  }

  /* SELF_BAN：要封的正好是自己 → 二次确认后带 force=1 重试（否则这条请求之后直接失联）。 */
  function addIpBan() {
    var ipEl = document.getElementById('bnIp');
    var ip = ((ipEl && ipEl.value) || '').trim();
    if (!ip) { toast('请输入要封禁的 IP', 'err'); return; }
    var payload = { ip: ip };
    var reasonEl = document.getElementById('bnIpReason');
    var reason = ((reasonEl && reasonEl.value) || '').trim();
    if (reason) payload.reason = reason;
    var daysEl = document.getElementById('bnIpDays');
    var days = parseInt((daysEl && daysEl.value) || '', 10);
    if (isFinite(days) && days > 0) payload.days = days;

    var post = function (force) {
      if (force) payload.force = '1';
      return api('/admin/banned-ips', 'POST', payload).then(function (j) {
        toast(j.message || '已封禁', 'ok');
        if (ipEl) ipEl.value = '';
        if (reasonEl) reasonEl.value = '';
        if (daysEl) daysEl.value = '';
        loadBanSummary(); loadBannedIps();
      }, function (e) {
        if (e && e.code === 'SELF_BAN') {
          return confirmDialog({
            title: '封禁自己的 IP',
            message: e.message + '\n\n确认要封禁自己的 IP 吗？提交后你将无法继续访问本站。',
            okText: '仍然封禁',
            danger: true
          }).then(function (ok) { if (ok) return post(true); });
        }
        toast(e.message, 'err');
      });
    };
    return post(false);
  }

  function renderEnvBans() {
    var box = document.getElementById('bnAutoList');
    if (!box) return;
    var list = state.envBans || [];
    if (!list.length) {
      box.innerHTML = empty('暂无自动封禁记录',
        '这里只记环境检测触发的时限封禁；管理员手工封禁与 IP 封禁各有自己的列表。', 'shieldCheck');
      return;
    }
    var LV = { high: 'bad', mid: 'warn' };
    var counts = state.envBanCounts || {};
    box.innerHTML = list.map(function (b) {
      var n = Number(counts[String(b.user_id)] || 0);
      return '<div class="item">' +
        '<div class="item-h"><b>' + esc(b.username || ('#' + b.user_id)) + '</b>' +
          '<span class="badge ' + (LV[b.level] || '') + '">' + esc(String(b.level || '').toUpperCase()) + '</span>' +
          '<span class="small muted">封 ' + (Number(b.days) || 0) + ' 天</span>' +
          (n >= 2 ? '<span class="badge warn" title="90 天内第 ' + n + ' 次，天数已按倍数升级">第 ' + n +
            ' 次</span>' : '') +
          '<span class="sp"></span><span class="item-meta">' + esc(fmtDate(b.created_at)) + '</span></div>' +
        '<div class="item-b">' + esc(friendlySignalReason(b.reason || '')) + '</div>' +
      '</div>';
    }).join('');
  }

  function loadEnvBans() {
    var box = document.getElementById('bnAutoList');
    if (!box) return Promise.resolve();
    box.innerHTML = loading();
    return api('/admin/env-bans?limit=100').then(function (j) {
      state.envBans = j.data || [];
      state.envBanCounts = j.counts90d || {};
      renderEnvBans();
    }, function (e) {
      box.innerHTML = empty('加载失败', e.message, 'alert');
    });
  }

  function renderAppeals() {
    var box = document.getElementById('bnAppeals');
    if (!box) return;
    var searchEl = document.getElementById('bnAppealSearch');
    var q = (searchEl ? searchEl.value : '').trim().toLowerCase();
    var list = (state.appeals || []).filter(function (a) {
      if (state.appealStatus && a.status !== state.appealStatus) return false;
      if (q) {
        var hay = ((a.username || '') + ' ' + (a.content || '') + ' ' + (a.ban_reason || '')).toLowerCase();
        if (hay.indexOf(q) < 0) return false;
      }
      return true;
    });
    if (!list.length) {
      box.innerHTML = empty((state.appeals || []).length ? '没有符合筛选条件的申诉' : '暂无申诉', '', 'message');
      return;
    }
    box.innerHTML = list.map(function (a) {
      var handled = a.status !== 'pending';
      var st = APPEAL_ST[a.status] || [a.status, ''];
      return '<div class="item">' +
        '<div class="item-h"><b>#' + Number(a.id) + ' ' + esc(a.username || '—') + '</b>' +
          '<span class="badge ' + st[1] + '">' + esc(st[0]) + '</span>' +
          '<span class="sp"></span><span class="item-meta">' + esc(fmtDate(a.created_at)) + '</span></div>' +
        '<div class="item-b" style="color:var(--ink-3)">封禁原因：' +
          esc(friendlySignalReason(a.ban_reason || '—')) + '</div>' +
        '<div class="item-b">' + esc(a.content || '') + '</div>' +
        (a.contact ? '<div class="item-foot">联系方式：' + esc(a.contact) + '</div>' : '') +
        (a.reply ? '<div class="item-reply">处理回复：' + esc(a.reply) + '</div>' : '') +
        '<div class="item-actions">' +
          (handled ? '' :
            '<input class="input" id="ar-' + Number(a.id) + '" placeholder="处理回复（可选）" ' +
              'style="flex:1;min-width:180px;max-width:340px">' +
            '<button class="btn sm solid" data-act="bn.appealResolve" data-id="' + Number(a.id) +
              '" data-action="approve">通过并解封</button>' +
            '<button class="btn sm danger" data-act="bn.appealResolve" data-id="' + Number(a.id) +
              '" data-action="reject">驳回</button>') +
          '<span class="sp"></span>' +
          '<button class="btn sm ghost" data-act="bn.appealDel" data-id="' + Number(a.id) +
            '" title="只删除这条记录，不影响账号封禁状态">删除记录</button>' +
        '</div>' +
      '</div>';
    }).join('');
  }

  function loadAppeals() {
    var box = document.getElementById('bnAppeals');
    if (!box) return Promise.resolve();
    box.innerHTML = loading();
    return api('/admin/appeals').then(function (j) {
      state.appeals = j.data || [];
      renderAppeals();
    }, function (e) {
      box.innerHTML = empty('加载失败', e.message, 'alert');
    });
  }

  function loadBanSummary() {
    return api('/admin/bans/summary').then(function (j) {
      var d = j.data || {};
      var put = function (id, v, cls) {
        var node = document.getElementById(id);
        if (!node) return;
        node.textContent = v;
        if (cls) node.className = 'v ' + cls;
      };
      put('bnStatTimed', Number(d.timed || 0), d.timed ? 'warn' : 'ok');
      put('bnStatPerm', Number(d.permanent || 0), d.permanent ? 'bad' : 'ok');
      put('bnStatIp', Number(d.ips || 0), d.ips ? 'warn' : 'ok');
      put('bnStatAuto', Number(d.auto7d || 0), '');
      put('bnStatAppeal', Number(d.appeals || 0), d.appeals ? 'warn' : 'ok');
      var sw = document.getElementById('bnMailSwitch');
      if (sw) {
        var on = d.mailEnabled !== false;
        sw.classList.toggle('on', on);
        sw.setAttribute('aria-checked', on ? 'true' : 'false');
      }
      var hours = document.getElementById('bnIpHours');
      if (hours) hours.textContent = String(d.ipHours || 6);
    }, function (e) {
      toast(e.message, 'err');
    });
  }

  function adminBansRender() {
    if (myRank() < 3) {
      el.inner.innerHTML = pageHead({ title: '封禁中心' }) +
        '<div class="notice">封禁中心<b>仅开发者可见</b>（涉及账号处置与来源 IP，权限收在最高一级）。</div>';
      return;
    }

    el.inner.innerHTML =
      pageHead({
        title: '封禁中心',
        sub: '封禁相关的一切都在这一页：账号、来源 IP、自动封禁记录、申诉、通知邮件。' +
          '「安全」页只负责检测（阈值 / 告警流水 / 客户端日志）。',
        actions: '<button class="btn sm ghost" data-act="bn.reload">' + icon('refresh', 13) + '刷新</button>'
      }) +
      stats([
        banStatCell('bnStatTimed', '时限封禁'),
        banStatCell('bnStatPerm', '永久停用'),
        banStatCell('bnStatIp', '封禁 IP'),
        banStatCell('bnStatAuto', '近 7 天自动封禁'),
        banStatCell('bnStatAppeal', '待处理申诉')
      ]) +

      '<div class="tag mt-16">账号封禁</div>' +
      card({
        title: '手动封禁账号',
        desc: '只做<b>有时限</b>的封禁（到期自动恢复）。永久停用请到「用户管理 → 编辑 → 状态」。' +
          '封禁会立即踢下线，并给该账号绑定的邮箱发一封说明邮件。',
        body:
          '<div class="row nowrap">' +
            '<input class="input" id="bnUser" placeholder="账号名或用户 ID">' +
            '<input class="input" id="bnDays" type="number" min="1" max="36500" placeholder="天数" style="max-width:110px">' +
            '<input class="input grow" id="bnReason" ' +
              'placeholder="原因（会写进邮件，建议说清楚：例如「多次在抓包环境登录」）">' +
            '<button class="btn danger" data-act="bn.ban" style="flex:0 0 auto">封禁</button>' +
          '</div>' +
          '<div class="hint">工作人员账号（开发者 / 管理员）不能被封；也不能封自己。</div>'
      }) +
      '<div class="mt-16">' + card({
        title: '生效中的账号封禁',
        desc: '按到期时间排序，永久停用排在前面。',
        actions: '<button class="btn sm ghost" data-act="bn.accountsReload">' + icon('refresh', 13) + '刷新</button>',
        body: '<div id="bnAccounts">' + loading() + '</div>'
      }) + '</div>' +

      '<div class="tag mt-16">来源 IP 封禁</div>' +
      card({
        title: '封禁 IP',
        desc: '被封 IP 的<b>任何接口请求</b>都会被拒绝（含登录、注册、发验证码）。支持单个 IPv4 / IPv6，' +
          '<b>不支持网段</b>；天数留空 = 永久。封的是来源 IP —— 同一出口下的其他人会一起被挡。' +
          '未登录客户端触发的自动封禁默认封 <b><span id="bnIpHours">6</span> 小时</b>。',
        actions: '<button class="btn sm ghost" data-act="bn.ipReload">' + icon('refresh', 13) + '刷新</button>',
        body:
          '<div class="row nowrap" style="margin-bottom:12px">' +
            '<input class="input" id="bnIp" placeholder="IPv4 / IPv6，如 1.2.3.4 或 240e:390:1:2::1">' +
            '<input class="input" id="bnIpReason" placeholder="原因（可选）" style="max-width:220px">' +
            '<input class="input" id="bnIpDays" type="number" min="0" max="36500" placeholder="天数（留空=永久）" style="max-width:180px">' +
            '<button class="btn danger" data-act="bn.ipAdd" style="flex:0 0 auto">封禁</button>' +
          '</div>' +
          '<div id="bnIps">' + loading() + '</div>'
      }) +

      '<div class="tag mt-16">自动封禁记录</div>' +
      card({
        title: '自动封禁记录',
        desc: '环境检测触发的时限封禁流水。<b>解封不会删掉记录</b>：90 天内第 2~3 次自动 ×2、' +
          '第 4 次起 ×3（封顶 30 天）。',
        actions: '<button class="btn sm ghost" data-act="bn.banLogReload">' + icon('refresh', 13) + '刷新</button>',
        body: '<div id="bnAutoList">' + loading() + '</div>'
      }) +

      '<div class="tag mt-16">用户申诉</div>' +
      card({
        title: '用户申诉',
        desc: '用户在客户端提交的申诉。「通过并解封」会同时解除时限封禁并回写处理结果。',
        actions: '<button class="btn sm ghost" data-act="bn.appealReload">' + icon('refresh', 13) + '刷新</button>',
        body:
          '<div class="toolbar">' +
            '<input class="input grow" id="bnAppealSearch" placeholder="搜索账号 / 内容…" data-input="bn.appealSearch">' +
            '<div class="chips">' +
              '<button class="chip on" data-act="bn.appealStatus" data-st="">全部</button>' +
              '<button class="chip" data-act="bn.appealStatus" data-st="pending">待处理</button>' +
              '<button class="chip" data-act="bn.appealStatus" data-st="approved">已通过</button>' +
              '<button class="chip" data-act="bn.appealStatus" data-st="rejected">已驳回</button>' +
            '</div>' +
          '</div>' +
          '<div id="bnAppeals">' + loading() + '</div>'
      }) +

      '<div class="tag mt-16">通知</div>' +
      card({
        title: '账号状态邮件',
        desc: '账号处置与申诉的每一步都会给用户绑定的邮箱发信：' +
          '<b>封禁</b>（原因 + 到期 + 怎么申诉）、<b>解封</b>、<b>申诉回执</b>、<b>申诉通过</b>、<b>申诉驳回</b>。' +
          '没填邮箱的账号跳过（不报错）；关掉后这些操作照常生效，只是不发信。<br>' +
          '<b>安全类邮件不受这个开关影响</b>：密码重置、邮箱变更、双重验证开关会照发 —— ' +
          '它们是账号被盗时唯一的警报渠道，不能因为「封禁邮件太吵」被一起关掉。',
        body:
          switchRow('发送封禁 / 申诉邮件', '关闭后封禁、解封、申诉都只记流水，不发信（安全类邮件照发）',
            true, 'bn.mailToggle', 'id="bnMailSwitch"') +
          '<div class="row mt-12">' +
            '<select class="input" id="bnMailKind" style="max-width:220px">' +
              '<optgroup label="封禁 / 申诉">' +
                '<option value="ban">封禁通知</option>' +
                '<option value="unban">解封通知</option>' +
                '<option value="appeal_ack">申诉回执</option>' +
                '<option value="appeal_ok">申诉通过</option>' +
                '<option value="appeal_reject">申诉驳回</option>' +
              '</optgroup>' +
              '<optgroup label="账号安全（始终发送）">' +
                '<option value="password_changed">密码已重置</option>' +
                '<option value="password_reset_admin">密码被管理员重置</option>' +
                '<option value="email_changed">邮箱已变更</option>' +
                '<option value="email_bound">邮箱绑定成功</option>' +
                '<option value="twofa">双重验证开关</option>' +
              '</optgroup>' +
            '</select>' +
            '<button class="btn sm ghost" data-act="bn.testMail">发送测试邮件</button>' +
            '<span class="small muted">只发到你自己的告警邮箱，不会打扰用户</span>' +
          '</div>'
      });

    loadBanSummary();
    loadBanAccounts();
    loadBannedIps();
    loadEnvBans();
    loadAppeals();
  }

  act('bn.reload', function () {
    loadBanSummary(); loadBanAccounts(); loadBannedIps(); loadEnvBans(); loadAppeals();
  });
  act('bn.accountsReload', function () { loadBanAccounts(); });
  act('bn.ipReload', function () { loadBannedIps(); });
  act('bn.banLogReload', function () { loadEnvBans(); });
  act('bn.appealReload', function () { loadAppeals(); });

  act('bn.ban', function () {
    var uEl = document.getElementById('bnUser');
    var dEl = document.getElementById('bnDays');
    var rEl = document.getElementById('bnReason');
    var user = uEl ? uEl.value.trim() : '';
    var days = parseInt(dEl ? dEl.value : '', 10);
    var reason = rEl ? rEl.value.trim() : '';
    if (!user) { toast('请填账号名或用户 ID', 'err'); return; }
    if (!isFinite(days) || days < 1) { toast('天数需 >= 1', 'err'); return; }
    return confirmDialog({
      title: '确认封禁',
      message: '封禁「' + user + '」' + days + ' 天？\n\n原因：' + (reason || '管理员手动封禁') + '\n\n' +
        '封禁会立即踢下线，并给该账号的邮箱发一封说明邮件。',
      okText: '封禁',
      danger: true
    }).then(function (ok) {
      if (!ok) return;
      return api('/admin/bans/account', 'POST', { user: user, days: days, reason: reason }).then(function (j) {
        toast(j.message || '已封禁', 'ok');
        ['bnUser', 'bnDays', 'bnReason'].forEach(function (id) {
          var node = document.getElementById(id);
          if (node) node.value = '';
        });
        loadBanSummary(); loadBanAccounts();
      }, function (e) { toast(e.message, 'err'); });
    });
  });

  act('bn.unban', function (b) {
    var id = Number(b.dataset.id);
    var name = b.dataset.name || ('#' + id);
    return confirmDialog({
      title: '解除封禁',
      message: '解除「' + name + '」的封禁？\n\n该账号可以立即重新登录。' +
        '只解除时限封禁，不影响管理员手工永久停用。',
      okText: '解除'
    }).then(function (ok) {
      if (!ok) return;
      return api('/admin/users/' + id + '/unban', 'POST', {}).then(function (j) {
        toast(j.message || '已解封', 'ok');
        loadBanSummary(); loadBanAccounts();
      }, function (e) { toast(e.message, 'err'); });
    });
  });

  act('bn.ipAdd', function () { addIpBan(); });

  act('bn.ipDel', function (b) {
    var ip = b.dataset.ip;
    return confirmDialog({
      title: '解除 IP 封禁',
      message: '解除对 ' + ip + ' 的封禁？解除后该 IP 可以立即访问所有接口。',
      okText: '解除'
    }).then(function (ok) {
      if (!ok) return;
      return api('/admin/banned-ips/' + encodeURIComponent(ip), 'DELETE', {}).then(function (j) {
        toast(j.message || '已解封', 'ok');
        loadBanSummary(); loadBannedIps();
      }, function (e) { toast(e.message, 'err'); });
    });
  });

  act('bn.appealStatus', function (b) {
    state.appealStatus = b.dataset.st || '';
    var box = b.parentElement;
    if (box) {
      var chips = box.querySelectorAll('.chip');
      for (var i = 0; i < chips.length; i++) chips[i].classList.toggle('on', chips[i] === b);
    }
    renderAppeals();
  });

  act('bn.appealSearch', function () { renderAppeals(); });

  act('bn.appealResolve', function (b) {
    var id = Number(b.dataset.id);
    var action = b.dataset.action;
    var input = document.getElementById('ar-' + id);
    var reply = ((input && input.value) || '').trim();
    return confirmDialog({
      title: action === 'approve' ? '通过申诉并解封' : '驳回申诉',
      message: action === 'approve'
        ? '通过后会立即解除该账号的时限封禁，并把处理回复发给用户。'
        : '驳回不会解除封禁，只把处理回复发给用户。',
      okText: action === 'approve' ? '通过并解封' : '驳回',
      danger: action !== 'approve'
    }).then(function (ok) {
      if (!ok) return;
      return api('/admin/appeals/' + id + '/resolve', 'POST', { action: action, reply: reply })
        .then(function (j) {
          toast(j.message || '已处理', 'ok');
          loadAppeals(); loadBanSummary(); loadBanAccounts();
        }, function (e) { toast(e.message, 'err'); });
    });
  });

  act('bn.appealDel', function (b) {
    var id = Number(b.dataset.id);
    return confirmDialog({
      title: '删除申诉记录',
      message: '只删除这条申诉记录，不影响账号当前的封禁状态。',
      okText: '删除',
      danger: true
    }).then(function (ok) {
      if (!ok) return;
      return api('/admin/appeals/' + id, 'DELETE', {}).then(function (j) {
        toast(j.message || '已删除', 'ok');
        loadAppeals(); loadBanSummary();
      }, function (e) { toast(e.message, 'err'); });
    });
  });

  /* 模板自测：只发给开发者自己的告警邮箱，绝不碰用户 */
  act('bn.testMail', function (b) {
    var kindEl = document.getElementById('bnMailKind');
    var kind = (kindEl && kindEl.value) || 'ban';
    busy(b, true, '发送中…');
    return api('/admin/bans/test-mail', 'POST', { kind: kind }).then(function (j) {
      toast(j.message || '已发送', 'ok');
    }, function (e) {
      toast(e.message, 'err');
    }).then(function () {
      busy(b, false);
    });
  });

  act('bn.mailToggle', function (b) {
    var on = !b.classList.contains('on');
    b.classList.toggle('on', on);
    b.setAttribute('aria-checked', on ? 'true' : 'false');
    return api('/admin/settings', 'PUT', { env_ban_mail_enabled: on ? '1' : '0' }).then(function (j) {
      toast(j.message || '已保存', 'ok');
    }, function (e) {
      b.classList.toggle('on', !on);
      toast(e.message, 'err');
    });
  });

  /* ══════════════════════════════════════════════════════════════════════════
     §18  路由表与启动
     ══════════════════════════════════════════════════════════════════════════ */

  function profileRender() {
    el.inner.innerHTML = profileHtml();
    return loadProfile();
  }

  function prefsRender() {
    el.inner.innerHTML =
      pageHead({ title: '偏好', sub: '登录方式与通知设置。' }) +
      card({
        title: '登录偏好',
        body:
          '<div class="set-row"><div style="flex:1;min-width:0"><div class="t">邮箱验证码登录</div>' +
            '<div class="d">允许使用邮箱验证码登录客户端与控制台</div></div>' +
            '<button class="sw" id="tgEmailLogin" data-act="account.toggle" data-key="email_login_enabled" ' +
              'role="switch" aria-checked="false"></button></div>' +
          '<div class="set-row"><div style="flex:1;min-width:0"><div class="t">登录邮件提醒</div>' +
            '<div class="d">新设备登录时向绑定邮箱发送安全提醒</div></div>' +
            '<button class="sw" id="tgNotify" data-act="account.toggle" data-key="login_notify_enabled" ' +
              'role="switch" aria-checked="false"></button></div>'
      });
    return loadPrefs();
  }

  function securityRender() {
    el.inner.innerHTML =
      pageHead({
        title: '登录与安全',
        sub: '双重验证、最近登录记录。发现陌生 IP 或非本人操作时，立即改密码。',
        actions: '<button class="btn sm ghost" data-act="account.logsRefresh">' + icon('refresh', 13) + '刷新</button>'
      }) +
      card({
        title: '登录双重验证',
        desc: '开启后，密码 / 密钥登录需要额外输入邮箱验证码（邮箱验证码登录本身已证明邮箱所有权，不受影响）。' +
          '<b>开与关都必须先验证绑定邮箱</b>。',
        body:
          '<div class="set-row"><div style="flex:1;min-width:0"><div class="t">双重验证</div>' +
            '<div class="d" id="tfaState">—</div></div>' +
            '<button class="sw" id="tg2fa" data-act="account.tfaOpen" role="switch" aria-checked="false"></button></div>' +
          '<div id="tfaPanel" hidden style="margin-top:12px;padding-top:12px;border-top:1px solid var(--line-2)">' +
            '<div class="hint" id="tfaPanelTip" style="margin-bottom:8px"></div>' +
            '<div class="row nowrap">' +
              '<input class="input" id="tfaCode" placeholder="邮箱收到的 6 位验证码" inputmode="numeric" style="max-width:190px">' +
              '<button class="btn" id="tfaSend" data-act="account.tfaSend" style="flex:0 0 auto">发送验证码</button>' +
              '<button class="btn solid" id="tfaOk" data-act="account.tfaConfirm">确认</button>' +
              '<button class="btn ghost" data-act="account.tfaCancel">取消</button>' +
            '</div>' +
          '</div>'
      }) +
      card({
        title: '最近登录记录',
        desc: '最近 30 次登录（含失败尝试）。登录 IP 仅开发者可见。',
        flush: true,
        body: '<div id="loginLogs">' + loading() + '</div>'
      });
    return loadSecurity();
  }

  /* ══════════════════════════════════════════════════════════════════════
     订阅管理（2026-12-18 恢复订阅制）
     · 爱发电付款：备注写了用户名 → webhook 直接开通；没写 → 进「待认领」
     · 待认领支持绑定到账号 / 作废；绑定后会记住这个爱发电账号，下次自动开通
     · 手动开通：线下转账、补偿、测试账号用
     ══════════════════════════════════════════════════════════════════════ */
  var SUB_STATE = { stats: null, afdian: [], unclaimed: 0, orders: [], total: 0, redeemCodes: [], redeemTotal: 0 };

  function subMoney(cents) {
    var c = Number(cents) || 0;
    return '￥' + (c % 100 === 0 ? String(c / 100) : (c / 100).toFixed(2));
  }

  function subStatCard(label, value, hint) {
    return '<div class="panel" style="padding:14px 16px">' +
      '<div class="muted" style="font-size:12px">' + esc(label) + '</div>' +
      '<div style="font-size:22px;font-weight:700;margin:4px 0">' + esc(value) + '</div>' +
      (hint ? '<div class="muted" style="font-size:11px">' + esc(hint) + '</div>' : '') + '</div>';
  }

  function subStatsHtml(s) {
    if (!s) return loading();
    return '<div style="display:grid;grid-template-columns:repeat(4,minmax(0,1fr));gap:12px">' +
      subStatCard('有效订阅', String(s.activeSubscriptions || 0), '含试用 ' + (s.trialSubscriptions || 0) + ' 个') +
      subStatCard('7 天内到期', String(s.subscriptionsExpiring7d || 0), '可提醒续费') +
      subStatCard('近 30 天收入', subMoney(s.subscriptionRevenue30dCents), '累计 ' + subMoney(s.subscriptionRevenueTotalCents)) +
      subStatCard('待认领订单', String(SUB_STATE.unclaimed || 0), '已付款但没对上账号') +
      '</div>';
  }

  function devSystemHtml(s) {
    if (!s) return loading();
    var on = !!s.subscriptionEnforced;
    var cfgOn = s.systemEnabled !== false;
    var badge = on ? '<span class="badge ok">已启用</span>' : '<span class="badge warn">已停用</span>';
    var text = on
      ? '当前已启用订阅系统：未开通或已到期的账号会被锁定设备与刷机功能。'
      : '当前已停用订阅系统：所有账号无需订阅即可使用全部功能，新订单与试用也已暂停。';
    var btn = '<button class="btn ' + (on ? 'danger' : 'solid') + '" data-act="devsys.toggle"' +
      (cfgOn ? '' : ' disabled') + '>' + (on ? '停用订阅系统' : '启用订阅系统') + '</button>';
    return card({
      title: '开发者 · 订阅系统开关',
      desc: '控制全站是否启用订阅系统，仅开发者可见和操作；改动立即生效并记入审计日志。',
      body: '<div class="row nowrap" style="align-items:center;gap:10px">' + badge +
          '<div class="cur" style="flex:1;min-width:0">' + esc(text) + '</div>' + btn +
        '</div>' +
        (cfgOn ? '' : '<div class="hint" style="margin-top:8px">服务端配置 subscription.enabled 已关闭，需要在配置中开启后才能启用。</div>')
    });
  }

  function subAfdianHtml(rows) {
    if (!rows.length) {
      return empty('没有待认领订单',
        '用户在爱发电付款后，备注里写了用户名就会直接开通，不会出现在这里。没写的才需要手动绑定。', 'crown');
    }
    var rowsHtml = rows.map(function (r) {
        var no = esc(r.outTradeNo);
        var ds = r.deliveryStatus || '';
        var dsText = ds === 'sent' ? '已私信买家' : ds === 'unconfigured' ? '未配私信 Token（可复制发买家）' : ds === 'failed' ? '私信失败' : ds === 'pending' ? '待发送（点重发私信）' : '';
        var cs = r.redeemCodeStatus || '';
        var csBadge = cs === 'used' ? ' <span class="badge ok">已使用</span>'
          : cs === 'disabled' ? ' <span class="badge bad">已失效</span>' : '';
        var canResend = cs !== 'used' && cs !== 'disabled';
        var codeCell = r.redeemCode
          ? '<div class="mono" style="font-size:11px">' + esc(r.redeemCode) + csBadge + '</div>' +
            (dsText ? '<div class="muted" style="font-size:11px">' + esc(dsText) + '</div>' : '') +
            (canResend ? '<button class="btn sm ghost" style="margin-top:4px" data-act="sub.resendCode" data-no="' + no + '">重发私信</button>' : '')
          : '<span class="muted">—</span>';
        return '<tr>' +
          '<td class="mono">' + no + '</td>' +
          '<td>' + esc(subMoney(r.amountCents)) + '</td>' +
          '<td class="muted">' + esc(r.remark || '—') + '</td>' +
          '<td class="muted nowrap">' + esc(fmtDate(r.createdAt)) + '</td>' +
          '<td>' + codeCell + '</td>' +
          '<td><div class="row nowrap">' +
            '<input class="input" id="subBind_' + no + '" placeholder="用户名" style="max-width:130px">' +
            '<button class="btn sm solid" data-act="sub.bind" data-no="' + no + '">绑定</button>' +
          '</div></td>' +
          '<td><button class="btn sm ghost" data-act="sub.reject" data-no="' + no + '">作废</button></td>' +
          '</tr>';
      }).join('');
    return '<div class="tbl-wrap"><table class="tbl"><thead><tr>' +
      '<th style="width:190px">爱发电订单号</th><th style="width:90px">金额</th>' +
      '<th style="width:170px">付款备注</th><th style="width:140px">付款时间</th>' +
      '<th style="width:210px">自动补发兑换码</th>' +
      '<th style="width:250px">绑定到账号</th><th style="width:70px"></th>' +
      '</tr></thead><tbody>' + rowsHtml + '</tbody></table></div>';
  }

  function subOrderStatus(s) {
    if (s === 'paid') return '<span class="badge ok">已支付</span>';
    if (s === 'pending') return '<span class="badge">待支付</span>';
    if (s === 'closed') return '<span class="badge">已关闭</span>';
    if (s === 'refunded') return '<span class="badge bad">已退款</span>';
    return '<span class="badge">' + esc(s || '—') + '</span>';
  }

  function subOrdersHtml(rows) {
    if (!rows.length) return empty('还没有订单', '客户端下单或爱发电付款后会自动出现。', 'crown');
    return '<div class="tbl-wrap"><table class="tbl compact"><thead><tr>' +
      '<th style="width:190px">订单号</th><th style="width:120px">用户</th>' +
      '<th style="width:100px">套餐</th><th style="width:80px">金额</th>' +
      '<th style="width:80px">状态</th><th style="width:80px">渠道</th>' +
      '<th style="width:140px">时间</th></tr></thead><tbody>' +
      rows.map(function (r) {
        return '<tr>' +
          '<td class="mono">' + esc(r.orderNo || '—') + '</td>' +
          '<td>' + esc(r.username || ('#' + (r.userId || ''))) + '</td>' +
          '<td>' + esc(r.planName || r.planCode || '—') + '</td>' +
          '<td>' + esc(subMoney(r.amountCents)) + '</td>' +
          '<td>' + subOrderStatus(r.status) + '</td>' +
          '<td class="muted">' + esc(SUB_PROVIDER_LABEL[String(r.provider || '').toLowerCase()] || r.provider || '—') + '</td>' +
          '<td class="muted nowrap">' + esc(fmtDate(r.paidAt || r.createdAt)) + '</td>' +
          '</tr>';
      }).join('') + '</tbody></table></div>';
  }

  function subCodeStatusBadge(s) {
    if (s === 'active') return '<span class="badge ok">有效</span>';
    if (s === 'used') return '<span class="badge">已使用</span>';
    if (s === 'disabled') return '<span class="badge bad">已失效</span>';
    return '<span class="badge">' + esc(s || '—') + '</span>';
  }

  /* 2026-12-30：兑换码列表 —— 展示使用人 / 绑定订单号 / 状态（自动补发码失效后显示「已失效」）。 */
  function subRedeemCodesHtml(rows) {
    if (!rows.length) return empty('还没有兑换码', '爱发电订单自动补发、或后台生成的兑换码会显示在这里。', 'crown');
    return '<div class="tbl-wrap"><table class="tbl compact"><thead><tr>' +
      '<th style="width:110px">兑换码</th><th style="width:130px">套餐 / 时长</th>' +
      '<th style="width:80px">状态</th><th style="width:140px">使用人</th>' +
      '<th style="width:200px">绑定订单号</th><th>备注 / 创建时间</th><th style="width:70px"></th>' +
      '</tr></thead><tbody>' +
      rows.map(function (r) {
        var plan = esc(r.planName || r.planCode || '—') + (r.durationDays ? ' · ' + Number(r.durationDays) + ' 天' : '');
        var who = r.usedBy
          ? (esc(r.usedByUsername || ('#' + r.usedBy)) + ' <span class="muted">#' + Number(r.usedBy) + '</span>')
          : '<span class="muted">—</span>';
        var orderNo = r.usedOrderNo || r.orderNo || '';
        var orderCell = orderNo
          ? '<span class="mono" style="font-size:11px;cursor:pointer" title="' + esc(orderNo) + '（点击复制）" data-act="sub.copyText" data-text="' + esc(orderNo) + '">' +
            esc(orderNo.length > 20 ? orderNo.slice(0, 10) + '…' + orderNo.slice(-6) : orderNo) + '</span>'
          : '<span class="muted">—</span>';
        var usedAt = r.usedAt ? '<div class="muted" style="font-size:11px">使用 ' + esc(fmtDate(r.usedAt)) + '</div>' : '';
        var toggle = r.status === 'active'
          ? '<button class="btn sm ghost" data-act="sub.codeToggle" data-id="' + Number(r.id) + '" data-status="disabled">停用</button>'
          : (r.status === 'disabled'
            ? '<button class="btn sm ghost" data-act="sub.codeToggle" data-id="' + Number(r.id) + '" data-status="active">启用</button>'
            : '');
        return '<tr>' +
          '<td class="mono" style="font-size:11px">' + esc(r.codePrefix || ('#' + r.id)) + '…</td>' +
          '<td>' + plan + '</td>' +
          '<td>' + subCodeStatusBadge(r.status) + '</td>' +
          '<td>' + who + usedAt + '</td>' +
          '<td>' + orderCell + '</td>' +
          '<td class="muted" style="font-size:11px">' + esc(r.note || '') + '<div>' + esc(fmtDate(r.createdAt)) + '</div></td>' +
          '<td>' + toggle + '</td>' +
          '</tr>';
      }).join('') + '</tbody></table></div>';
  }

  var SUB_CODE_MODAL = null;

  function subCodeGenOpen() {
    if (SUB_CODE_MODAL) { SUB_CODE_MODAL.close(); SUB_CODE_MODAL = null; }
    var m = openModal({
      title: '生成兑换码',
      body: '<div class="field"><label for="scPlan">套餐</label>' +
          '<select class="select" id="scPlan">' +
            '<option value="monthly">月度订阅（30 天）</option>' +
            '<option value="yearly">年度订阅（365 天）</option>' +
            '<option value="__custom">自定义天数</option>' +
          '</select></div>' +
        '<div class="field"><label for="scDays">天数</label>' +
          '<input class="input" id="scDays" type="number" min="1" max="36500" placeholder="留空按套餐天数；自定义时必填">' +
          '<div class="hint">兑换后从当前到期日往后叠加，不会覆盖剩余时间。</div></div>' +
        '<div class="field"><label for="scCount">生成数量</label>' +
          '<input class="input" id="scCount" type="number" min="1" max="100" value="1"></div>' +
        '<div class="field"><label for="scNote">备注</label>' +
          '<input class="input" id="scNote" maxlength="200" placeholder="可选，如：活动赠送 / 补偿"></div>',
      footer: '<div class="sp"></div><button class="btn" data-close>取消</button>' +
        '<button class="btn solid" data-act="sub.codeGenOk">' + icon('plus', 13) + '生成</button>'
    });
    SUB_CODE_MODAL = m;
    m.footer.querySelector('[data-close]').addEventListener('click', function () { m.close(); SUB_CODE_MODAL = null; });
    return m;
  }

  act('sub.codeGen', function () { subCodeGenOpen(); });

  act('sub.codeGenOk', function (btn) {
    var planEl = document.getElementById('scPlan');
    var planCode = planEl ? planEl.value : 'monthly';
    var daysEl = document.getElementById('scDays');
    var days = parseInt((daysEl && daysEl.value) || '', 10);
    var countEl = document.getElementById('scCount');
    var count = parseInt((countEl && countEl.value) || '1', 10);
    var noteEl = document.getElementById('scNote');
    var note = noteEl ? noteEl.value.trim() : '';
    var body = { count: (isFinite(count) && count > 0) ? Math.min(100, count) : 1, note: note };
    if (planCode === '__custom') planCode = '';
    if (planCode) body.planCode = planCode;
    if (isFinite(days) && days > 0) body.durationDays = days;
    if (!body.planCode && !body.durationDays) { toast('请选择套餐或填写自定义天数', 'warn'); return; }
    busy(btn, true, '生成中…');
    return api('/admin/subscription/redeem-codes', 'POST', body).then(function (j) {
      var codes = (j.data && j.data.codes) || [];
      var text = codes.map(function (c) { return c.code; }).join('\n');
      if (SUB_CODE_MODAL) { SUB_CODE_MODAL.close(); SUB_CODE_MODAL = null; }
      openModal({
        title: '已生成 ' + codes.length + ' 个兑换码',
        body: '<div class="hint" style="margin-bottom:8px">明文只显示这一次，请立即复制保存（列表中只展示前缀）。</div>' +
          '<textarea class="textarea" id="scResult" readonly style="min-height:140px;font-family:ui-monospace,Consolas,monospace">' + esc(text) + '</textarea>',
        footer: '<div class="sp"></div><button class="btn solid" data-copy>复制全部</button><button class="btn" data-close>关闭</button>',
        onMount: function (h) {
          h.footer.querySelector('[data-close]').addEventListener('click', function () { h.close(); });
          h.footer.querySelector('[data-copy]').addEventListener('click', function () { copyText(text, '已复制 ' + codes.length + ' 个兑换码'); });
        }
      });
      toast(j.message || '已生成兑换码', 'ok');
      loadSubscriptions();
    }, function (e) { toast(e.message, 'err'); }).then(function () { busy(btn, false); });
  });

  act('sub.copyText', function (b) { copyText(b.dataset.text || '', '已复制订单号'); });

  function subGrantForm() {
    return '<div class="grid-2">' +
      '<div class="field"><label for="subGrantUser">账号</label>' +
        '<input class="input" id="subGrantUser" placeholder="用户名"></div>' +
      '<div class="field"><label for="subGrantPlan">套餐</label>' +
        '<select class="select" id="subGrantPlan">' +
          '<option value="monthly">月度订阅（30 天）</option>' +
          '<option value="yearly">年度订阅（365 天）</option>' +
        '</select></div>' +
      '<div class="field"><label for="subGrantDays">自定义天数</label>' +
        '<input class="input" id="subGrantDays" placeholder="留空按套餐天数">' +
        '<div class="hint">续费是叠加的：从当前到期日往后加，不会覆盖剩余时间。</div></div>' +
      '<div class="field"><label for="subGrantNote">备注</label>' +
        '<input class="input" id="subGrantNote" placeholder="如「微信转账补偿」"></div>' +
      '</div>' +
      '<button class="btn solid" data-act="sub.grant">' + icon('plus', 13) + '开通 / 续费</button>';
  }

  function adminSubscriptionsRender() {
    var devTools = myRank() >= 3
      ? '<div class="mt-16">' + card({
          title: '开发者 · 修改用户订阅时间',
          desc: '输入用户 ID 或用户名，可自由增减订阅天数、设为指定到期日、设为永久或撤销订阅；改动都会记入审计日志。',
          body:
            '<div class="row nowrap" style="max-width:540px">' +
              '<input class="input" id="devSubRef" placeholder="用户 ID 或用户名" autocomplete="off">' +
              '<button class="btn solid" data-act="devsub.open" style="flex:0 0 auto">' + icon('clock', 13) + '打开管理</button>' +
            '</div>'
        }) + '</div>'
      : '';
    var devSystem = myRank() >= 3
      ? '<div class="mt-16" id="devSystem">' + loading() + '</div>'
      : '';
    el.inner.innerHTML =
      pageHead({
        title: '订阅',
        sub: '订阅到期后客户端会锁定设备与刷机功能（登录、日志、更新、设置仍可用）。爱发电付款备注写用户名可自动开通。',
        actions: '<button class="btn sm ghost" data-act="sub.refresh">' + icon('refresh', 13) + '刷新</button>'
      }) +
      '<div id="subStats">' + loading() + '</div>' +
      devSystem +
      devTools +
      '<div class="mt-16">' + card({
        title: '待认领的爱发电订单',
        desc: '用户付款时没写备注、或备注里的用户名不存在，就会落到这里：系统会自动生成兑换码并私信买家，核对后也可以手动绑定账号。',
        flush: true,
        body: '<div style="padding:10px 16px;border-bottom:1px solid rgba(255,255,255,.06);display:flex;gap:8px;align-items:center;justify-content:space-between">' +
            '<span class="muted" style="font-size:12px">Webhook 掉单时点这里，主动向爱发电拉取最近订单补入账（后台每 3 分钟也会自动同步）</span>' +
            '<button class="btn sm ghost nowrap" data-act="sub.syncAfdian">' + icon('refresh', 13) + '同步爱发电订单</button>' +
          '</div>' +
          '<div id="subAf">' + loading() + '</div>'
      }) + '</div>' +
      '<div class="mt-16">' + card({
        title: '手动开通 / 续费',
        desc: '线下转账、补偿、测试账号用。会记一条 source=admin 的订阅与审计事件。',
        body: subGrantForm()
      }) + '</div>' +
      '<div class="mt-16">' + card({
        title: '兑换码',
        desc: '最近 30 个兑换码。用户兑换后自动绑定使用人与订单号（爱发电补发码绑定爱发电订单号；普通码生成一笔 0 元兑换订单）。订单已开通或作废时，该订单自动补发的兑换码会标记为已失效。',
        flush: true,
        body: '<div style="padding:10px 16px;border-bottom:1px solid rgba(255,255,255,.06);display:flex;gap:8px;align-items:center;justify-content:space-between">' +
            '<span class="muted" style="font-size:12px">兑换码明文只在生成时显示一次；点击订单号可复制</span>' +
            '<button class="btn sm solid nowrap" data-act="sub.codeGen">' + icon('plus', 13) + '生成兑换码</button>' +
          '</div>' +
          '<div id="subCodes">' + loading() + '</div>'
      }) + '</div>' +
      '<div class="mt-16">' + card({
        title: '最近订单',
        desc: '客户端下单与爱发电实付订单都在这里，按时间倒序。',
        flush: true,
        body: '<div id="subOrders">' + loading() + '</div>'
      }) + '</div>';

    loadSubscriptions();
  }

  function loadSubscriptions() {
    api('/admin/subscription/stats').then(function (j) {
      SUB_STATE.stats = j.data;
      var n = document.getElementById('subStats');
      if (n) n.innerHTML = subStatsHtml(j.data);
      var ds = document.getElementById('devSystem');
      if (ds) ds.innerHTML = devSystemHtml(j.data);
    }, function (e) { toast(e.message, 'err'); });

    api('/admin/subscription/afdian-orders?status=unclaimed').then(function (j) {
      SUB_STATE.afdian = j.data || [];
      SUB_STATE.unclaimed = (j.meta && j.meta.unclaimed) || SUB_STATE.afdian.length;
      var n = document.getElementById('subAf');
      if (n) n.innerHTML = subAfdianHtml(SUB_STATE.afdian);
      var s = document.getElementById('subStats');
      if (s && SUB_STATE.stats) s.innerHTML = subStatsHtml(SUB_STATE.stats);
    }, function (e) { toast(e.message, 'err'); });

    api('/admin/subscription/orders?limit=30').then(function (j) {
      var d = j.data || {};
      SUB_STATE.orders = d.orders || [];
      SUB_STATE.total = d.total || 0;
      var n = document.getElementById('subOrders');
      if (n) n.innerHTML = subOrdersHtml(SUB_STATE.orders) +
        (SUB_STATE.total > SUB_STATE.orders.length
          ? '<div style="padding:10px 16px" class="muted">共 ' + esc(String(SUB_STATE.total)) + ' 条，显示最近 ' + SUB_STATE.orders.length + ' 条</div>'
          : '');
    }, function (e) { toast(e.message, 'err'); });

    api('/admin/subscription/redeem-codes?limit=30').then(function (j) {
      var d = j.data || {};
      SUB_STATE.redeemCodes = d.codes || [];
      SUB_STATE.redeemTotal = d.total || 0;
      var n = document.getElementById('subCodes');
      if (n) n.innerHTML = subRedeemCodesHtml(SUB_STATE.redeemCodes) +
        (SUB_STATE.redeemTotal > SUB_STATE.redeemCodes.length
          ? '<div style="padding:10px 16px" class="muted">共 ' + esc(String(SUB_STATE.redeemTotal)) + ' 条，显示最近 ' + SUB_STATE.redeemCodes.length + ' 条</div>'
          : '');
    }, function (e) { toast(e.message, 'err'); });
  }

  act('sub.refresh', function () { loadSubscriptions(); });

  // 2026-12-29：主动同步爱发电最近订单（Webhook 掉单兜底；后台每 3 分钟也会自动跑一次）。
  act('sub.syncAfdian', function (b) {
    busy(b, true, '同步中…');
    return api('/admin/subscription/afdian-orders/sync', 'POST', {})
      .then(function (j) {
        toast(j.message || '已同步', 'ok');
        loadSubscriptions();
      }, function (e) { toast(e.message, 'err'); })
      .then(function () { busy(b, false); });
  });

  act('devsys.toggle', function (btn) {
    var s = SUB_STATE.stats || {};
    var on = !!s.subscriptionEnforced;
    var next = !on;
    return confirmDialog({
      title: next ? '启用订阅系统' : '停用订阅系统',
      message: next
        ? '启用后，未开通或已过期的账号会立刻被锁定设备与刷机功能。\n\n确定启用订阅系统？'
        : '停用后，所有账号都无需订阅即可使用全部设备与刷机功能，新订单与试用也会暂停。\n\n确定停用订阅系统？',
      okText: next ? '启用' : '停用',
      danger: !next
    }).then(function (ok) {
      if (!ok) return;
      busy(btn, true, '处理中…');
      return api('/admin/subscription/system', 'POST', { enabled: next }).then(function (j) {
        toast(j.message || (next ? '订阅系统已启用' : '订阅系统已停用'), 'ok');
        loadSubscriptions();
      }, function (e) {
        toast(e.message, 'err');
      }).then(function () { busy(btn, false); });
    });
  });

  act('sub.codeToggle', function (b) {
    var id = Number(b.dataset.id) || 0;
    var next = b.dataset.status === 'active' ? 'active' : 'disabled';
    if (!id) return;
    busy(b, true);
    return api('/admin/subscription/redeem-codes/' + id, 'PUT', { status: next })
      .then(function (j) {
        toast(j.message || '已更新', 'ok');
        loadSubscriptions();
      }, function (e) { toast(e.message, 'err'); })
      .then(function () { busy(b, false); });
  });

  act('sub.bind', function (b) {
    var no = b.dataset.no;
    var input = document.getElementById('subBind_' + no);
    var name = input ? input.value.trim() : '';
    if (!name) { toast('请先填要绑定的用户名', 'warn'); return; }
    return api('/admin/subscription/afdian-orders/' + encodeURIComponent(no) + '/bind', 'POST', { username: name })
      .then(function (j) {
        toast(j.message || '已绑定并开通', 'ok');
        loadSubscriptions();
      }, function (e) { toast(e.message, 'err'); });
  });

  act('sub.reject', function (b) {
    var no = b.dataset.no;
    return confirmDialog({
      title: '作废订单',
      message: '把爱发电订单 ' + no + ' 标记为无效？\n\n不会自动收回已经开通的订阅；该订单自动补发的兑换码会立即失效。',
      okText: '作废',
      danger: true
    }).then(function (ok) {
      if (!ok) return;
      return api('/admin/subscription/afdian-orders/' + encodeURIComponent(no) + '/reject', 'POST', {})
        .then(function (j) { toast(j.message || '已作废', 'ok'); loadSubscriptions(); },
          function (e) { toast(e.message, 'err'); });
    });
  });

  // 2026-12-29：重发「自动补发兑换码」的爱发电私信（买家说没收到、或后来才配好 API Token 时用）。
  act('sub.resendCode', function (b) {
    var no = b.dataset.no;
    busy(b, true);
    return api('/admin/subscription/afdian-orders/' + encodeURIComponent(no) + '/resend-code', 'POST', {})
      .then(function (j) {
        toast(j.message || '已处理', j.success ? 'ok' : 'warn');
        loadSubscriptions();
      }, function (e) { toast(e.message, 'err'); })
      .then(function () { busy(b, false); });
  });

  act('sub.grant', function () {
    var username = ((document.getElementById('subGrantUser') || {}).value || '').trim();
    var planCode = ((document.getElementById('subGrantPlan') || {}).value || '').trim();
    var days = parseInt(((document.getElementById('subGrantDays') || {}).value || '').trim(), 10);
    var note = ((document.getElementById('subGrantNote') || {}).value || '').trim();
    if (!username) { toast('请填用户名', 'warn'); return; }
    var body = { username: username, planCode: planCode, note: note };
    if (isFinite(days) && days > 0) body.days = days;
    return confirmDialog({
      title: '开通订阅',
      message: '给「' + username + '」开通 ' + planCode + (body.days ? '（' + body.days + ' 天）' : '') + '？\n\n续费会从当前到期日往后叠加。',
      okText: '开通'
    }).then(function (ok) {
      if (!ok) return;
      return api('/admin/subscription/grant', 'POST', body).then(function (j) {
        toast(j.message || '已开通', 'ok');
        loadSubscriptions();
      }, function (e) { toast(e.message, 'err'); });
    });
  });

  /* ══════════════════════════════════════════════════════════════════════
     开发者 · 管理用户订阅时间（2026-12-19）
     · 仅开发者（rank 3）可用：查询任意用户的订阅详情，自由设置到期时间
     · 对接：GET /admin/subscription/user、POST /admin/subscription/set-period、/revoke
     ══════════════════════════════════════════════════════════════════════ */
  var DEVSUB = { ref: '', user: null, data: null };
  var devSubModal = null;

  function devSubLocalInput(d) {
    var p = function (n) { return String(n).padStart(2, '0'); };
    return d.getFullYear() + '-' + p(d.getMonth() + 1) + '-' + p(d.getDate()) +
      'T' + p(d.getHours()) + ':' + p(d.getMinutes());
  }

  function devSubHtml(d) {
    if (!d) return empty('加载失败', '', 'alert');
    var u = d.user || {};
    var sub = d.subscription || null;
    var live = !!(d.licensed && sub && (sub.permanent || Number(sub.daysLeft) > 0));
    var badgeKind = '';
    var badgeText = '';
    var line = '';
    if (d.isStaff) {
      badgeKind = 'info';
      badgeText = '管理员账号';
      line = '管理员 / 开发者账号免订阅，全部功能默认可用。';
    } else if (!d.enforced) {
      badgeKind = 'warn';
      badgeText = '订阅校验已关闭';
      line = '当前全局关闭了订阅校验，所有账号都可以直接使用。';
    } else if (live) {
      var trialing = sub.status === 'trialing';
      badgeKind = trialing ? 'info' : 'ok';
      badgeText = trialing ? '试用中' : '订阅有效';
      line = (sub.planName ? esc(sub.planName) + ' · ' : '') +
        (sub.permanent
          ? '永久有效'
          : '到期时间 ' + esc(fmtDate(sub.periodEnd)) + '（剩余 ' + Number(sub.daysLeft) + ' 天）') +
        ((sub.source && sub.source !== 'trial') ? ' · 来源：' + esc(usubSourceLabel(sub.source)) : '');
    } else if (sub) {
      badgeKind = 'bad';
      badgeText = '已到期';
      line = (sub.planName ? esc(sub.planName) + ' · ' : '') +
        '到期时间 ' + esc(fmtDate(sub.periodEnd)) +
        ((sub.source && sub.source !== 'trial') ? ' · 来源：' + esc(usubSourceLabel(sub.source)) : '');
    } else {
      badgeKind = '';
      badgeText = '未开通';
      line = '该用户还没有任何订阅记录，可以直接在下方开通。';
    }
    var trial = d.trial || {};
    var af = d.afdian || {};
    return '<div class="sec"><div class="t">当前订阅状态</div>' +
        '<div class="cur" style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">' +
          '<span class="badge ' + badgeKind + '">' + esc(badgeText) + '</span><span>' + line + '</span>' +
        '</div>' +
        '<div class="cur muted" style="margin-top:6px;font-size:11.5px">' +
          '用户 #' + Number(u.id) + ' ' + esc(u.username || '') +
          ' · 试用：' + (trial.used ? '已领取' : (trial.enabled ? '未领取（' + Number(trial.days) + ' 天）' : '未开启')) +
          (af.nickname ? ' · 爱发电昵称：' + esc(af.nickname) : '') +
        '</div>' +
      '</div>' +
      '<div class="sec"><div class="t">调整到期时间</div>' +
        '<div class="row nowrap" style="margin-bottom:12px">' +
          '<span class="small muted nowrap">备注</span>' +
          '<input class="input" id="devSubNote" maxlength="200" placeholder="可选，写入订阅审计事件（如：补偿 / 测试 / 活动赠送）">' +
        '</div>' +
        '<div class="grid-2">' +
          '<div><div class="cur" style="margin-bottom:6px"><b>增加天数</b>：在当前到期日上叠加</div>' +
            '<div class="row nowrap">' +
              '<input class="input" id="devSubAddDays" type="number" min="1" max="36500" placeholder="如 30">' +
              '<button class="btn solid" data-act="devsub.addDays" style="flex:0 0 auto">增加</button>' +
            '</div></div>' +
          '<div><div class="cur" style="margin-bottom:6px"><b>设为从现在起 N 天</b>：覆盖，可缩短</div>' +
            '<div class="row nowrap">' +
              '<input class="input" id="devSubSetDays" type="number" min="1" max="36500" placeholder="如 7">' +
              '<button class="btn" data-act="devsub.setDays" style="flex:0 0 auto">设为</button>' +
            '</div></div>' +
        '</div>' +
        '<div class="grid-2 mt-12">' +
          '<div><div class="cur" style="margin-bottom:6px"><b>设为指定到期日</b>：按本地时间</div>' +
            '<div class="row nowrap">' +
              '<input class="input" id="devSubEnd" type="datetime-local">' +
              '<button class="btn" data-act="devsub.setEnd" style="flex:0 0 auto">设置</button>' +
            '</div></div>' +
          '<div><div class="cur" style="margin-bottom:6px"><b>永久 / 撤销</b></div>' +
            '<div class="row nowrap">' +
              '<button class="btn" data-act="devsub.permanent">设为永久</button>' +
              '<button class="btn danger" data-act="devsub.revoke"' + (d.licensed ? '' : ' disabled') + '>撤销当前订阅</button>' +
            '</div></div>' +
        '</div>' +
        '<div class="hint" style="margin-top:10px">直接改到期日是无条件覆盖（与正常续费叠加不同）；撤销会立刻收回设备与刷机功能；如需立刻过期，用撤销。</div>' +
      '</div>';
  }

  function devSubLoad() {
    var box = document.getElementById('devSubBox');
    if (box) box.innerHTML = loading();
    return api('/admin/subscription/user?ref=' + encodeURIComponent(DEVSUB.ref)).then(function (j) {
      DEVSUB.data = j.data || null;
      DEVSUB.user = (j.data && j.data.user) || null;
      var n = document.getElementById('devSubBox');
      if (n) n.innerHTML = devSubHtml(DEVSUB.data);
      if (devSubModal && DEVSUB.user && DEVSUB.user.username) {
        var t = devSubModal.el.querySelector('.modal-h .t');
        if (t) t.textContent = '订阅时间 · ' + DEVSUB.user.username;
      }
      var dt = document.getElementById('devSubEnd');
      if (dt && !dt.value) {
        var sub = DEVSUB.data && DEVSUB.data.subscription;
        var base = sub && sub.periodEnd ? new Date(sub.periodEnd) : null;
        if (!base || isNaN(base.getTime()) || base.getTime() < Date.now()) {
          base = new Date(Date.now() + 30 * 86400000);
        }
        dt.value = devSubLocalInput(base);
      }
    }, function (e) {
      var n = document.getElementById('devSubBox');
      if (n) n.innerHTML = empty('加载失败', e.message, 'alert');
      toast(e.message, 'err');
    });
  }

  function devSubOpen(ref, name) {
    if (myRank() < 3) { toast('只有开发者可以修改用户的订阅时间', 'err'); return; }
    var v = String(ref == null ? '' : ref).trim();
    if (!v) { toast('请输入用户 ID 或用户名', 'warn'); return; }
    DEVSUB.ref = v;
    DEVSUB.user = null;
    DEVSUB.data = null;
    if (devSubModal) { devSubModal.close(); devSubModal = null; }
    var m = openModal({
      title: '订阅时间 · ' + (name || v),
      width: 'wide',
      body: '<div id="devSubBox">' + loading() + '</div>',
      footer: '<span class="small muted">仅开发者可用 · 改动会记入订阅审计事件</span>' +
        '<div class="sp"></div><button class="btn" data-close>关闭</button>'
    });
    devSubModal = m;
    m.footer.querySelector('[data-close]').addEventListener('click', function () { m.close(); });
    devSubLoad();
    return m;
  }

  function devSubNote() {
    var el = document.getElementById('devSubNote');
    return el ? el.value.trim() : '';
  }

  function devSubAfter(j) {
    toast((j && j.message) || '已更新', 'ok');
    devSubLoad();
    if (document.getElementById('subStats')) loadSubscriptions();
  }

  act('devsub.open', function () {
    devSubOpen(((document.getElementById('devSubRef') || {}).value || '').trim());
  });

  act('devsub.addDays', function (btn) {
    var n = parseInt(((document.getElementById('devSubAddDays') || {}).value || '').trim(), 10);
    if (!isFinite(n) || n <= 0) { toast('请输入要增加的天数', 'warn'); return; }
    busy(btn, true, '处理中…');
    return api('/admin/subscription/set-period', 'POST', { ref: DEVSUB.ref, addDays: n, note: devSubNote() })
      .then(devSubAfter, function (e) { toast(e.message, 'err'); })
      .then(function () { busy(btn, false); });
  });

  act('devsub.setDays', function (btn) {
    var n = parseInt(((document.getElementById('devSubSetDays') || {}).value || '').trim(), 10);
    if (!isFinite(n) || n <= 0) { toast('请输入要设为的天数', 'warn'); return; }
    busy(btn, true, '处理中…');
    return api('/admin/subscription/set-period', 'POST', { ref: DEVSUB.ref, setDays: n, note: devSubNote() })
      .then(devSubAfter, function (e) { toast(e.message, 'err'); })
      .then(function () { busy(btn, false); });
  });

  act('devsub.setEnd', function (btn) {
    var raw = ((document.getElementById('devSubEnd') || {}).value || '').trim();
    if (!raw) { toast('请选择到期时间', 'warn'); return; }
    var d = new Date(raw);
    if (isNaN(d.getTime())) { toast('到期时间格式不正确', 'err'); return; }
    if (d.getTime() <= Date.now()) { toast('到期日必须晚于现在；要立刻过期请用「撤销当前订阅」', 'warn'); return; }
    busy(btn, true, '处理中…');
    return api('/admin/subscription/set-period', 'POST', { ref: DEVSUB.ref, periodEnd: d.toISOString(), note: devSubNote() })
      .then(devSubAfter, function (e) { toast(e.message, 'err'); })
      .then(function () { busy(btn, false); });
  });

  act('devsub.permanent', function (btn) {
    var name = (DEVSUB.user && DEVSUB.user.username) || DEVSUB.ref;
    return confirmDialog({
      title: '设为永久订阅',
      message: '把「' + name + '」的订阅设为永久有效？\n\n到期日会写成 9999-12-31，之后不会自动到期。',
      okText: '设为永久'
    }).then(function (ok) {
      if (!ok) return;
      busy(btn, true, '处理中…');
      return api('/admin/subscription/set-period', 'POST', { ref: DEVSUB.ref, permanent: true, note: devSubNote() })
        .then(devSubAfter, function (e) { toast(e.message, 'err'); })
        .then(function () { busy(btn, false); });
    });
  });

  act('devsub.revoke', function (btn) {
    var name = (DEVSUB.user && DEVSUB.user.username) || DEVSUB.ref;
    var uid = (DEVSUB.user && DEVSUB.user.id) || DEVSUB.ref;
    return confirmDialog({
      title: '撤销订阅',
      message: '撤销「' + name + '」的当前订阅？\n\n撤销后设备与刷机功能会立刻锁定（登录、日志、更新、设置仍可用）。',
      okText: '撤销订阅',
      danger: true
    }).then(function (ok) {
      if (!ok) return;
      busy(btn, true, '处理中…');
      return api('/admin/subscription/revoke', 'POST', { userId: uid, reason: devSubNote() || '开发者撤销' })
        .then(devSubAfter, function (e) { toast(e.message, 'err'); })
        .then(function () { busy(btn, false); });
    });
  });

  /* ══════════════════════════════════════════════════════════════════════
     我的订阅（2026-12-19）
     · 普通用户的订阅界面：状态卡 / 套餐 / 爱发电绑定与认领 / 兑换码 / 我的订单
     · 接口走 /api/subscription/*（服务端内部重写到 /api/v2/subscription/*）
     ══════════════════════════════════════════════════════════════════════ */
  var USUB = { ent: null, plans: null, meta: null, link: null, orders: null };
  var USUB_SOURCE = {
    afdian: '爱发电',
    order: '在线支付',
    redeem: '兑换码',
    trial: '免费试用',
    admin: '管理员开通',
    legacy: '历史会员',
    key: '卡密激活'
  };

  function usubSourceLabel(s) {
    var k = String(s || '').toLowerCase();
    return USUB_SOURCE[k] || (s ? String(s) : '');
  }

  function usubProviderLabel(p) {
    var k = String(p || '').toLowerCase();
    if (k === 'epay') return '在线支付';
    if (k === 'afdian') return '爱发电';
    if (k === 'sandbox') return '沙箱';
    if (k === 'wechat') return '微信';
    if (k === 'alipay') return '支付宝';
    if (k === 'redeem') return '兑换码';
    return p ? String(p) : '—';
  }
  var SUB_PROVIDER_LABEL = { epay: '在线支付', afdian: '爱发电', sandbox: '沙箱', wechat: '微信', alipay: '支付宝', admin: '管理员', redeem: '兑换码' };

  function usubStatusHtml(ent) {
    if (!ent) return loading();
    var sub = ent.subscription || null;
    var trial = ent.trial || {};
    var live = !!(ent.licensed && sub && (sub.permanent || Number(sub.daysLeft) > 0));
    var badgeKind = '';
    var badgeText = '';
    var title = '';
    var meta = '';
    var note = '';
    var side = '';
    var actions = '';
    var cls = '';

    if (ent.isStaff) {
      badgeKind = 'info';
      badgeText = '管理员账号';
      title = '免订阅，全部功能可用';
      meta = '管理员与开发者账号自动拥有全部权限，无需开通订阅。';
      side = '<div class="sub-big"><b>∞</b><span>免订阅</span></div>';
    } else if (!ent.enforced) {
      badgeKind = 'warn';
      badgeText = '订阅校验已关闭';
      title = '当前全部功能开放使用';
      meta = '作者已临时关闭订阅校验，所有账号都可以直接使用设备与刷机功能。';
      side = '<div class="sub-big muted"><b>—</b><span>无需订阅</span></div>';
    } else if (live) {
      var trialing = sub.status === 'trialing';
      cls = ' on';
      badgeKind = trialing ? 'info' : 'ok';
      badgeText = trialing ? '试用中' : '订阅有效';
      title = esc(sub.planName || (trialing ? '免费试用' : '订阅'));
      var srcSuffix = (sub.source && sub.source !== 'trial') ? ' · ' + esc(usubSourceLabel(sub.source)) : '';
      if (sub.permanent) {
        meta = '永久有效' + srcSuffix;
        side = '<div class="sub-big"><b>永久</b><span>有效期</span></div>';
      } else {
        meta = '有效期至 ' + esc(fmtDate(sub.periodEnd)) + srcSuffix;
        side = '<div class="sub-big"><b>' + Number(sub.daysLeft) + '</b><span>剩余天数</span></div>';
        if (Number(sub.daysLeft) <= 7) note = '订阅即将到期，续费后到期时间会自动叠加。';
      }
    } else if (sub) {
      cls = ' bad';
      badgeKind = 'bad';
      badgeText = '已到期';
      title = '订阅已到期';
      meta = (sub.planName ? esc(sub.planName) + ' · ' : '') +
        '到期时间 ' + esc(fmtDate(sub.periodEnd)) +
        ((sub.source && sub.source !== 'trial') ? ' · ' + esc(usubSourceLabel(sub.source)) : '');
      side = '<div class="sub-big muted"><b>0</b><span>剩余天数</span></div>';
      note = esc(ent.reason || '续费后即可恢复设备与刷机功能，剩余数据不受影响。');
    } else {
      badgeKind = '';
      badgeText = '未开通';
      title = '还没有开通订阅';
      meta = esc(ent.reason || '设备与刷机功能需要订阅后使用。');
      side = '<div class="sub-big muted"><b>0</b><span>剩余天数</span></div>';
    }

    if (!ent.isStaff && ent.enforced && trial.enabled && trial.eligible) {
      actions += '<button class="btn solid" data-act="usub.trial">领取 ' + esc(String(trial.days)) + ' 天免费试用</button>';
      if (!note) note = '每个账号可领取一次免费试用，试用到期后恢复正常订阅校验。';
    }

    return '<div class="sub-hero' + cls + '">' +
      '<div class="sub-hero-main">' +
        '<span class="badge ' + badgeKind + '">' + esc(badgeText) + '</span>' +
        '<div class="sub-title">' + title + '</div>' +
        (meta ? '<div class="sub-meta">' + meta + '</div>' : '') +
        (note ? '<div class="sub-note">' + note + '</div>' : '') +
        (actions ? '<div class="sub-actions">' + actions + '</div>' : '') +
      '</div>' +
      '<div class="sub-hero-side">' + side + '</div>' +
    '</div>';
  }

  function usubPlansHtml(plans, meta) {
    if (!plans) return loading();
    if (meta && meta.enforced === false) {
      return '<div class="hint">订阅系统当前已停用，所有功能免费开放，无需购买套餐。</div>';
    }
    if (!plans.length) return empty('暂无可购套餐', '作者还没有上架套餐，请稍后再来看看。', 'crown');
    var afUrl = (meta && meta.afdianUrl) || '';
    var pm = (meta && meta.paymentMethods) || {};
    var epayOn = !!pm.epay;
    return '<div class="plan-grid">' + plans.map(function (p) {
      var days = Number(p.durationDays) || 0;
      var isYear = days >= 300;
      var tag = p.badge || (isYear ? '推荐' : '');
      var subLine = esc(days + ' 天，到期前可续费叠加');
      if (days >= 60 && Number(p.priceCents) > 0) {
        var perMonth = Math.round(Number(p.priceCents) / (days / 30));
        subLine = esc(days + ' 天，平均每月 ' + subMoney(perMonth));
      }
      var planAfUrl = p.afdianUrl || afUrl;
      var btn = '';
      if (planAfUrl) {
        btn += '<a class="btn solid wide" style="text-decoration:none" href="' + esc(planAfUrl) +
          '" target="_blank" rel="noopener">去爱发电开通（推荐）' + icon('external', 12) + '</a>';
      }
      if (epayOn) {
        btn += '<button class="btn' + (planAfUrl ? ' ghost' : ' solid') + ' wide"' +
          (planAfUrl ? ' style="margin-top:8px"' : '') +
          ' data-act="usub.buy" data-plan="' + esc(p.code || '') + '">在线支付（支付宝 / 微信）</button>';
      }
      if (!btn) btn = '<button class="btn wide" disabled>支付通道暂未开放</button>';
      return '<div class="plan-card' + (tag ? ' rec' : '') + '">' +
        '<div class="plan-top" style="min-height:20px">' + (tag ? '<span class="badge">' + esc(tag) + '</span>' : '') + '</div>' +
        '<div class="plan-name">' + esc(p.name || p.code || '订阅') + '</div>' +
        '<div class="plan-price"><b>' + esc(subMoney(p.priceCents)) + '</b><span>/ ' + esc(String(days)) + ' 天</span></div>' +
        '<div class="plan-sub">' + subLine + '</div>' +
        '<ul class="plan-feats">' +
          '<li>' + icon('check', 14) + '<span>解锁全部设备与刷机功能</span></li>' +
          '<li>' + icon('check', 14) + '<span>续费自动叠加，不浪费剩余时间</span></li>' +
          '<li>' + icon('check', 14) + '<span>登录、更新、日志与设置始终可用</span></li>' +
        '</ul>' +
        '<div style="margin:12px 0 6px;padding:9px 10px;border-radius:8px;background:#dc2626;color:#fff;font-size:14px;font-weight:900;text-align:center;letter-spacing:.5px;box-shadow:0 3px 10px rgba(220,38,38,.35)">⚠ 虚拟商品 · 不退不换</div>' +
        btn +
      '</div>';
    }).join('') + '</div>';
  }

  function usubBindHtml() {
    var lk = USUB.link;
    if (!lk) return loading();
    var nick = lk.nickname || '';
    var hasLinked = !!lk.afdianUserId;
    return '<div class="set-row">' +
        '<div style="flex:1;min-width:0">' +
          '<div class="t">爱发电昵称</div>' +
          '<div class="d">' +
            (nick ? '已绑定：<b>' + esc(nick) + '</b>' : '还没有绑定爱发电昵称') +
            (hasLinked ? ' · 已关联爱发电账号' : '') +
          '</div>' +
        '</div>' +
        (nick ? '<span class="badge ok">已绑定</span>' : '<span class="badge">未绑定</span>') +
      '</div>' +
      '<div class="row nowrap mt-12">' +
        '<input class="input" id="usubNick" maxlength="32" placeholder="' +
          (nick ? '输入新的爱发电昵称可改绑' : '填写你的爱发电昵称') + '">' +
        '<button class="btn solid" data-act="usub.bindNick" style="flex:0 0 auto">' + (nick ? '改绑' : '绑定') + '</button>' +
        (nick ? '<button class="btn ghost" data-act="usub.unbindNick" style="flex:0 0 auto">解除</button>' : '') +
      '</div>' +
      '<div class="hint" style="margin-top:8px">绑定后，在爱发电付款时留言写这个昵称会自动到账；之后用同一爱发电账号付款，不写留言也会自动开通。</div>' +
      '<hr class="hr">' +
      '<div class="set-row" style="border-bottom:0;padding-bottom:0">' +
        '<div style="flex:1;min-width:0">' +
          '<div class="t">凭订单号认领</div>' +
          '<div class="d">已经付款但没到账？把爱发电订单号粘进来，立即开通到当前账号。</div>' +
        '</div>' +
      '</div>' +
      '<div class="row nowrap mt-8">' +
        '<input class="input" id="usubClaimNo" placeholder="爱发电订单号">' +
        '<button class="btn" data-act="usub.claim" style="flex:0 0 auto">认领订单</button>' +
      '</div>';
  }

  function usubOrdersHtml(rows) {
    if (!rows) return loading();
    if (!rows.length) return empty('还没有订单', '在爱发电付款或客户端下单后，订单会出现在这里。', 'crown');
    return '<div class="tbl-wrap"><table class="tbl compact"><thead><tr>' +
      '<th style="width:220px">订单号</th><th style="width:110px">套餐</th><th style="width:80px">金额</th>' +
      '<th style="width:80px">状态</th><th style="width:80px">渠道</th><th style="width:140px">时间</th>' +
      '</tr></thead><tbody>' +
      rows.map(function (r) {
        var st = ORDER_STATUS[r.status] || [r.status || '—', ''];
        return '<tr>' +
          '<td class="mono">' + esc(r.orderNo || '—') + '</td>' +
          '<td>' + esc(r.planName || r.planCode || '—') + '</td>' +
          '<td>' + esc(subMoney(r.amountCents)) + '</td>' +
          '<td><span class="badge ' + st[1] + '">' + esc(st[0]) + '</span></td>' +
          '<td class="muted">' + esc(usubProviderLabel(r.provider)) + '</td>' +
          '<td class="muted nowrap">' + esc(fmtDate(r.paidAt || r.createdAt)) + '</td>' +
        '</tr>';
      }).join('') + '</tbody></table></div>';
  }

  function loadUsubMe() {
    return api('/subscription/me').then(function (j) {
      USUB.ent = j.data || null;
      var n = document.getElementById('usubHero');
      if (n) n.innerHTML = usubStatusHtml(USUB.ent);
    }, function (e) {
      var n = document.getElementById('usubHero');
      if (n) n.innerHTML = empty('订阅状态加载失败', e.message, 'alert');
      toast(e.message, 'err');
    });
  }

  function loadUsubPlans() {
    return api('/subscription/plans').then(function (j) {
      USUB.plans = j.data || [];
      USUB.meta = j.meta || {};
      var n = document.getElementById('usubPlans');
      if (n) n.innerHTML = usubPlansHtml(USUB.plans, USUB.meta);
    }, function (e) {
      var n = document.getElementById('usubPlans');
      if (n) n.innerHTML = empty('套餐加载失败', e.message, 'alert');
      toast(e.message, 'err');
    });
  }

  function loadUsubLink() {
    return api('/subscription/afdian/link').then(function (j) {
      USUB.link = j.data || { nickname: '', afdianUserId: '' };
      var n = document.getElementById('usubBind');
      if (n) n.innerHTML = usubBindHtml();
    }, function (e) {
      var n = document.getElementById('usubBind');
      if (n) n.innerHTML = empty('加载失败', e.message, 'alert');
    });
  }

  function loadUsubOrders() {
    return api('/subscription/orders?limit=20').then(function (j) {
      USUB.orders = j.data || [];
      var n = document.getElementById('usubOrders');
      if (n) n.innerHTML = usubOrdersHtml(USUB.orders);
    }, function (e) {
      var n = document.getElementById('usubOrders');
      if (n) n.innerHTML = empty('订单加载失败', e.message, 'alert');
    });
  }

  function loadUserSubscription() {
    return Promise.all([loadUsubMe(), loadUsubPlans(), loadUsubLink(), loadUsubOrders()]);
  }

  function refreshUsubAll() {
    loadUsubMe();
    loadUsubPlans();
    loadUsubLink();
    loadUsubOrders();
  }

  function userSubscriptionRender() {
    var uname = (state.me && state.me.username) || '';
    el.inner.innerHTML =
      pageHead({
        title: '我的订阅',
        sub: '订阅后可使用全部设备与刷机功能；到期后设备与刷机功能会锁定，登录、刷机记录、更新与设置仍可用。',
        actions: '<button class="btn sm ghost" data-act="usub.refresh">' + icon('refresh', 13) + '刷新</button>'
      }) +
      '<div id="usubVoidNotice" style="margin-bottom:18px;padding:18px 22px;border-radius:14px;border:3px solid #ff4d4f;background:linear-gradient(90deg,#b91c1c 0%,#dc2626 55%,#ea580c 100%);color:#fff;font-size:19px;font-weight:900;line-height:1.65;display:flex;gap:12px;align-items:center;box-shadow:0 10px 30px rgba(220,38,38,.45);letter-spacing:.3px">' +
        '<span style="flex:0 0 auto;font-size:34px;line-height:1">⚠</span>' +
        '<span><span style="display:inline-block;background:#fff;color:#b91c1c;padding:2px 10px;border-radius:6px;font-size:19px;font-weight:900;margin-right:8px;white-space:nowrap">虚拟商品 · 不退不换</span>订阅属于虚拟商品，支付成功即自动开通，<u>一经售出/开通后不支持退款、退换</u>，请确认账号、套餐和金额后再付款。</span>' +
      '</div>' +
      '<div id="usubHero">' + loading() + '</div>' +
      '<div class="mt-16">' + card({
        title: '选择套餐',
        desc: '主推「去爱发电开通」：爱发电付款时留言填写用户名可自动到账、自动开通。支付宝 / 微信在线支付作为第二通道保留。续费从当前到期日往后叠加。',
        body: '<div id="usubPlans">' + loading() + '</div>',
        footer: uname
          ? '<span>爱发电付款留言填你的用户名：<b class="mono">' + esc(uname) + '</b></span>' +
            '<span class="sp"></span>' +
            '<button class="btn sm ghost" data-act="usub.copyUser">' + icon('copy', 12) + '复制用户名</button>'
          : ''
      }) + '</div>' +
      '<div class="split mt-16">' +
        '<div>' + card({
          title: '爱发电自动到账',
          desc: '绑定爱发电昵称，或凭爱发电订单号认领已付款订单。',
          body: '<div id="usubBind">' + loading() + '</div>'
        }) + '</div>' +
        '<div>' + card({
          title: '兑换码',
          desc: '输入兑换码立即兑换；已有订阅时天数自动叠加。',
          body:
            '<div class="row nowrap">' +
              '<input class="input" id="usubRedeemCode" placeholder="输入兑换码" autocomplete="off">' +
              '<button class="btn solid" data-act="usub.redeem" style="flex:0 0 auto">兑换</button>' +
            '</div>' +
            '<div class="hint" style="margin-top:8px">兑换码不区分大小写，兑换成功后立即生效、不可撤销。</div>',
          footer: '<span class="muted">还没有兑换码？在上方选择套餐即可开通。</span>'
        }) + '</div>' +
      '</div>' +
      '<div class="mt-16">' + card({
        title: '我的订单',
        desc: '最近 20 条订单记录。',
        flush: true,
        body: '<div id="usubOrders">' + loading() + '</div>'
      }) + '</div>';

    loadUserSubscription();
  }

  act('usub.refresh', function () { refreshUsubAll(); });

  act('usub.copyUser', function () {
    var uname = (state.me && state.me.username) || '';
    if (uname) copyText(uname, '已复制用户名：' + uname);
  });

  act('usub.trial', function (btn) {
    return confirmDialog({
      title: '领取免费试用',
      message: '确认领取免费试用？\n\n每个账号仅可领取一次，试用到期后设备与刷机功能会再次锁定。',
      okText: '领取'
    }).then(function (ok) {
      if (!ok) return;
      busy(btn, true, '领取中…');
      return api('/subscription/trial', 'POST', {}).then(function (j) {
        toast(j.message || '已开通试用', 'ok');
        refreshUsubAll();
      }, function (e) {
        toast(e.message, 'err');
      }).then(function () { busy(btn, false); });
    });
  });

  // 在线支付（果仔支付 / 易支付）：虚拟商品不退不换二次确认 → 创建订单 → 打开支付页完成支付宝/微信付款 → 轮询订单自动到账
  act('usub.buy', function (btn) {
    var plan = btn.getAttribute('data-plan') || '';
    if (!plan) return;
    var pl = (USUB.plans || []).filter(function (x) { return x.code === plan; })[0] || {};
    var planLabel = (pl.name || plan) + (pl.priceCents ? '（' + subMoney(pl.priceCents) + '）' : '');
    return confirmDialog({
      title: '⚠ 虚拟商品 · 不退不换',
      message: '订阅属于虚拟商品，支付成功后立即自动开通，开通后不支持退款、退换。\n\n即将购买：' + planLabel + '\n请确认账号、套餐与金额无误后再继续付款。',
      okText: '已了解，继续支付',
      danger: true
    }).then(function (ok) {
      if (!ok) return;
      var w = window.open('about:blank', '_blank');
      busy(btn, true, '正在创建订单…');
      return api('/subscription/orders', 'POST', { planCode: plan, provider: 'epay' }).then(function (j) {
        var d = (j && j.data) || {};
        if (!d.payUrl) throw new Error((j && j.message) || '下单失败：未返回支付链接');
        if (w && !w.closed) { w.location.href = d.payUrl; } else { window.location.href = d.payUrl; }
        toast('订单已创建，请在新打开的页面完成支付', 'ok');
        var orderId = d.id;
        var tries = 0;
        var timer = setInterval(function () {
          tries++;
          if (tries > 60) { clearInterval(timer); return; }
          api('/subscription/orders/' + encodeURIComponent(orderId)).then(function (r) {
            if (r && r.data && r.data.status === 'paid') {
              clearInterval(timer);
              toast('支付成功，订阅已自动开通', 'ok');
              refreshUsubAll();
            }
          }, function () {});
        }, 3000);
      }, function (e) {
        if (w && !w.closed) { try { w.close(); } catch (_) {} }
        toast(e.message || '下单失败', 'err');
      }).then(function () { busy(btn, false); });
    });
  });

  act('usub.bindNick', function (btn) {
    var input = document.getElementById('usubNick');
    var v = input ? input.value.trim() : '';
    if (!v) { toast('请先填写你的爱发电昵称', 'warn'); return; }
    busy(btn, true, '保存中…');
    return api('/subscription/afdian/link', 'POST', { nickname: v }).then(function (j) {
      toast(j.message || '已绑定', 'ok');
      refreshUsubAll();
    }, function (e) {
      toast(e.message, 'err');
    }).then(function () { busy(btn, false); });
  });

  act('usub.unbindNick', function () {
    return confirmDialog({
      title: '解除绑定',
      message: '解除后，爱发电付款留言写昵称将不再自动匹配到你的账号。',
      okText: '解除',
      danger: true
    }).then(function (ok) {
      if (!ok) return;
      return api('/subscription/afdian/link', 'POST', { nickname: '' }).then(function (j) {
        toast(j.message || '已解除绑定', 'ok');
        refreshUsubAll();
      }, function (e) {
        toast(e.message, 'err');
      });
    });
  });

  act('usub.claim', function (btn) {
    var input = document.getElementById('usubClaimNo');
    var v = input ? input.value.trim() : '';
    if (!v) { toast('请先填写爱发电订单号', 'warn'); return; }
    busy(btn, true, '认领中…');
    return api('/subscription/afdian/claim', 'POST', { orderNo: v }).then(function (j) {
      toast(j.message || '认领成功', 'ok');
      if (input) input.value = '';
      refreshUsubAll();
    }, function (e) {
      toast(e.message, 'err');
    }).then(function () { busy(btn, false); });
  });

  act('usub.redeem', function (btn) {
    var input = document.getElementById('usubRedeemCode');
    var v = input ? input.value.trim() : '';
    if (!v) { toast('请先输入兑换码', 'warn'); return; }
    busy(btn, true, '兑换中…');
    return api('/subscription/redeem', 'POST', { code: v }).then(function (j) {
      toast(j.message || '兑换成功', 'ok');
      if (input) input.value = '';
      refreshUsubAll();
    }, function (e) {
      toast(e.message, 'err');
    }).then(function () { busy(btn, false); });
  });

  ROUTES = {
    overview: { label: '概览', group: '工作台', rank: 0, render: overviewRender },
    subscription: { label: '订阅', group: '工作台', rank: 0, render: userSubscriptionRender },
    flash: { label: '刷机记录', group: '工作台', rank: 0, render: flashRender },
    keys: { label: '密钥', group: '工作台', rank: 0, render: keysRender },
    feedback: { label: '反馈', group: '工作台', rank: 0, render: feedbackRender },
    'account/profile': { label: '资料', group: '账号', rank: 0, render: profileRender },
    'account/prefs': { label: '偏好', group: '账号', rank: 0, render: prefsRender },
    'account/security': { label: '登录与安全', group: '账号', rank: 0, render: securityRender },
    'admin/ops': { label: '运营', group: '管理', rank: 2, render: opsRender },
    'admin/subscriptions': { label: '订阅', group: '管理', rank: 2, render: adminSubscriptionsRender },
    'admin/flash': { label: '刷机记录', group: '管理', rank: 2, render: adminFlashRender },
    'admin/users': { label: '用户', group: '管理', rank: 2, render: adminUsersRender },
    'admin/security': { label: '安全', group: '管理', rank: 2, render: adminSecurityRender },
    'admin/bans': { label: '封禁', group: '管理', rank: 3, render: adminBansRender }
  };

  /* ── 动效层（2026-12-12） ────────────────────────────────────────────────
     与业务逻辑完全解耦：只加 class、只读 DOM、只改 transform/opacity。
     ① 路由切换时给 #viewInner 加 .view-enter，让新内容整体上浮淡入；
     ② 面板 / 表格行 / 列表条目按顺序错峰进场（纯 CSS nth-child）；
     ③ 读数条里的纯数字做一次短促的滚动（起点是终值的 55%，900ms 指数缓出），
        终值由 SSR/接口直出，动画只是补刀 —— 动画没跑也一定是正确的数字；
     ④ 侧栏选中项的白色胶囊在切换时滑到新位置。
     全部遵守 prefers-reduced-motion：命中就什么都不做。 */
  var ANIM = {
    reduced: false,
    /* 数字滚动：只处理纯整数（含负数），其余原样显示 */
    countUp: function (node) {
      if (this.reduced) return;
      var raw = (node.textContent || '').trim();
      if (!/^-?\d+$/.test(raw)) return;
      var to = parseInt(raw, 10);
      if (!isFinite(to) || Math.abs(to) > 9999999) return;
      var from = Math.round(to * 0.55);
      if (from === to) return;
      var t0 = performance.now();
      var dur = 900;
      var tick = function (now) {
        var p = Math.min(1, (now - t0) / dur);
        var eased = 1 - Math.pow(2, -10 * p);
        node.textContent = String(Math.round(from + (to - from) * eased));
        if (p < 1) requestAnimationFrame(tick);
        else node.textContent = String(to);
      };
      node.textContent = String(from);
      requestAnimationFrame(tick);
    },
    /* 路由进场 */
    enterView: function () {
      var root = document.getElementById('viewInner');
      if (!root) return;
      root.classList.remove('view-enter');
      /* 强制回流，保证连续两次进入时动画都会重放 */
      void root.offsetWidth;
      root.classList.add('view-enter');
      if (this.reduced) return;
      var stats = root.querySelectorAll('.stat .v');
      for (var i = 0; i < stats.length; i++) {
        (function (node, delay) {
          setTimeout(function () { ANIM.countUp(node); }, delay);
        })(stats[i], 120 + i * 60);
      }
    },
    init: function () {
      try {
        this.reduced = !!(window.matchMedia &&
          window.matchMedia('(prefers-reduced-motion: reduce)').matches);
      } catch (e) { this.reduced = false; }
      if (this.reduced) {
        document.documentElement.classList.add('no-motion');
      }
    }
  };

  /* ── 磨砂玻璃卡片（2026-12-13）─────────────────────────────────────────
     与官网同一套交互契约（见 _archive/website/public/css/frost.css 与
     官网 components/3d/GlassCards.tsx）：
       · 指针在卡片内移动 → 写 --mx / --my（光斑与边缘提亮的位置）
                              --rx / --ry（倾斜角，≤4°）
                              --spot（光斑可见度）
         并加 .is-tilting（该类下 transform 不做过渡 → 1:1 跟手）；
       · 移出 → 移除 is-tilting 与 inline transform，--spot 归 0，
         靠 CSS 里 .55s 的 transform 过渡平滑复原。

     用事件委托而不是给每张卡片挂监听：控制台的卡片是 innerHTML 拼出来的
     （换路由就换一批 DOM），逐个挂会漏；委托只要一个 document 监听。

     边界：
       · 只在「支持悬停的精确指针」下启用 —— 触屏没有 hover，tilt 无意义；
       · prefers-reduced-motion 下完全停用；
       · 滚动时光标不动但卡片在动 —— 监听 scroll 用最后一次坐标重算。
     ────────────────────────────────────────────────────────────────────── */
  var GLASS = {
    MAX_TILT: 4,
    SELECTOR: '.panel, .plan-card, .login-card',
    reduced: false,
    enabled: false,
    raf: 0,
    card: null,
    localX: 0,
    localY: 0,

    apply: function () {
      this.raf = 0;
      var card = this.card;
      if (!card) return;
      var rect = card.getBoundingClientRect();
      if (rect.width < 4 || rect.height < 4) return;
      // 归一化到 0..1 再映射到 ±MAX_TILT：光标越靠边倾斜越大，中心保持水平。
      var nx = Math.min(Math.max(this.localX / rect.width, 0), 1);
      var ny = Math.min(Math.max(this.localY / rect.height, 0), 1);
      var rx = (0.5 - ny) * 2 * this.MAX_TILT;
      var ry = (nx - 0.5) * 2 * this.MAX_TILT;
      card.style.setProperty('--mx', this.localX.toFixed(1) + 'px');
      card.style.setProperty('--my', this.localY.toFixed(1) + 'px');
      card.style.setProperty('--rx', rx.toFixed(2) + 'deg');
      card.style.setProperty('--ry', ry.toFixed(2) + 'deg');
      card.style.setProperty('--spot', '1');
      card.style.transform =
        'perspective(1100px) translateY(-3px) ' +
        'rotateX(' + rx.toFixed(2) + 'deg) rotateY(' + ry.toFixed(2) + 'deg)';
    },

    schedule: function () {
      if (!this.raf) this.raf = requestAnimationFrame(this.apply.bind(this));
    },

    resetCard: function (card) {
      card.classList.remove('is-tilting');
      card.style.removeProperty('transform');
      card.style.setProperty('--spot', '0');
    },

    reset: function () {
      if (this.raf) { cancelAnimationFrame(this.raf); this.raf = 0; }
      if (this.card) { this.resetCard(this.card); this.card = null; }
    },

    onPointerMove: function (e) {
      var target = e.target;
      var el = (target && target.closest) ? target.closest(this.SELECTOR) : null;
      if (el !== this.card) {
        if (this.card) this.resetCard(this.card);
        this.card = el || null;
      }
      if (!this.card) return;
      var rect = this.card.getBoundingClientRect();
      this.localX = e.clientX - rect.left;
      this.localY = e.clientY - rect.top;
      if (!this.card.classList.contains('is-tilting')) this.card.classList.add('is-tilting');
      this.schedule();
    },

    onScroll: function () {
      // 滚动时指针没动但卡片相对视口在动 —— 用最后一次局部坐标重算。
      if (this.card) this.schedule();
    },

    init: function () {
      this.reduced = !!(window.matchMedia &&
        window.matchMedia('(prefers-reduced-motion: reduce)').matches);
      if (this.reduced) return;
      var fine = !!(window.matchMedia &&
        window.matchMedia('(hover: hover) and (pointer: fine)').matches);
      if (!fine) return;
      this.enabled = true;
      var self = this;
      document.addEventListener('pointermove', function (e) { self.onPointerMove(e); }, { passive: true });
      document.addEventListener('pointerleave', function () { self.reset(); });
      window.addEventListener('blur', function () { self.reset(); });
      window.addEventListener('scroll', function () { self.onScroll(); }, { passive: true });
    }
  };

  /* ── 启动 ─────────────────────────────────────────────────────────────── */
  hooks.onLogout = resetAuth;
  onAuthed = function () { enterApp(); };

  ANIM.init();
  GLASS.init();
  initShell();
  bindActions(document);
  initAccountFileInputs();
  initAuth();
  initFooter();

  if (state.token) {
    enterApp().then(function (ok) {
      if (!ok) showLoginView();
    });
  } else {
    showLoginView();
  }
})();
