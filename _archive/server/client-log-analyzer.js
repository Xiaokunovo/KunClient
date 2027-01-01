/**
 * 客户端上传日志「智能分析」引擎（2026-12-31）
 *
 * 输入：客户端上传的日志信封 { build, note, meta, files:[{name,size,content(base64)|text}] }
 * 输出：面向开发者/客服的结构化诊断：
 *   headline / severity / summary / stats / issues[]（按类聚合并带排查建议）
 *   timeline[]（关键时刻轨迹）/ device[]（芯片·串口·镜像缺失等）/ suggestions[]
 *
 * 纯函数、无外部依赖；规则按日志实际文案迭代（见 _archive/server 日志样例）。
 */
'use strict';

const KB = [
  {
    id: 'mtk_handshake',
    title: 'MTK BROM/DA 握手或串口打开失败',
    severity: 'error',
    re: /GET_HW_CODE|打开\s*COM\d*\s*失败|端口未打开|BROM.*(握手|失败|超时)|握手.*(失败|超时)|Preloader.*(超时|失败)|DA.*(发送|握手|失败)|Firehose.*(握手|失败|发送失败)|Sync.*fail|同步失败|串口.*(打开失败|被占用|异常)/i,
    advice: '1) 确认设备关机后按住音量键（或短接测试点）再插入 USB，停留在 BROM/Preloader 模式；2) 换 USB 2.0 口与数据线，避开 Hub/前置口；3) 到设备管理器看是否有黄色感叹号或未知设备，重装 MTK VCOM/CDC 驱动并关闭杀毒拦截；4) 关闭手机助手/其它刷机工具释放 COM 口，以管理员身份运行 KunClient；5) 仍失败可尝试更换 DA 文件或降低波特率。',
  },
  {
    id: 'device_not_found',
    title: '设备未被识别（未进入对应模式 / 驱动缺失）',
    severity: 'error',
    re: /未找到\s*MTK\s*设备|未发现串口|未检测到.*设备|no devices\/emulators found|未检测到\s*fastboot|未找到.*fastboot|device not found|waiting for device|无可用设备|没有检测到设备/i,
    advice: '1) 确认操作模式：MTK 需关机后按住音量键插线进入 BROM/Preloader，Fastboot 需关机后按住音量下进 Bootloader；2) 换数据线/USB 2.0 口，避免前置口与 Hub；3) 在设备管理器检查端口/未知设备并安装对应驱动；4) 关闭手机助手、杀毒等占用 ADB/USB 的软件；5) 小米等机型确认已解锁 Bootloader 并在手机上授权电脑。',
  },
  {
    id: 'partition_read',
    title: '分区表读取失败',
    severity: 'error',
    re: /未找到分区信息|读取分区表.*失败|分区表.*(失败|为空|错误)|partition.*(not found|read fail)|gpt.*(fail|error)/i,
    advice: '1) 设备需正常开机进入系统，开启 USB 调试并解锁屏幕；2) 手机弹窗点「允许 USB 调试」，用 adb devices 确认状态为 device；3) 重启 adb server 或更换数据线/端口；4) Fastboot 模式读分区需确认机型支持对应命令。',
  },
  {
    id: 'image_missing',
    title: '镜像文件缺失 / 镜像目录不完整',
    severity: 'warn',
    re: /镜像缺失|缺少.*(镜像|文件)|文件不存在|找不到.*(镜像|文件)|no such file|missing.*(img|image)/i,
    advice: '1) 镜像目录需与 scatter 完整匹配，补齐缺失的 .img；2) 重新完整解压官方包（避免解压中断）；3) 路径不要含特殊符号或过长中文，可放到磁盘根目录再试。',
  },
  {
    id: 'auth_sign',
    title: '签名 / 授权 / 解锁状态校验失败',
    severity: 'error',
    re: /签名.*(失败|错误|无效)|验签.*失败|auth.*(fail|error)|digest.*(fail|error)|FDL.*(失败|错误|拒绝)|解锁.*失败|bootloader.*(locked|lock)|device is locked|not allowed in locked state/i,
    advice: '1) 确认机型对应的 FDL/DA 认证材料与签名方式（内置签名仅支持部分机型）；2) OPPO/一加需 digest + sign 材料；3) 未解锁机型需先完成 Bootloader 解锁或走对应授权流程；4) 确认镜像为官方未改签版本。',
  },
  {
    id: 'permission',
    title: '权限不足 / 文件被占用',
    severity: 'error',
    re: /拒绝访问|Access is denied|权限不足|需要管理员|0x5\b|Permission denied|requires elevation/i,
    advice: '1) 右键 KunClient「以管理员身份运行」；2) 关闭杀毒/安全卫士对驱动安装和端口写入的拦截；3) 检查镜像目录是否被其它程序占用或位于只读路径。',
  },
  {
    id: 'account',
    title: '账号 / 订阅状态被拦截',
    severity: 'error',
    re: /LICENSE_REQUIRED|订阅.*(到期|失效|无效|拦截)|未登录|登录失败|token.*(失效|过期)|401\b|403\b|unauthorized/i,
    advice: '1) 检查客户端登录状态与订阅有效期；2) 退出后重新登录并刷新订阅状态；3) 到期可通过控制台「我的订阅」续费或兑换码恢复。',
  },
  {
    id: 'network',
    title: '网络请求 / 服务器连接失败',
    severity: 'warn',
    re: /请求超时|请求失败|网络.*(失败|异常|不可用)|timeout|DNS|fetch failed|连接.*失败|SSL|certificate|Connection refused|ECONN|socket|无法访问服务器/i,
    advice: '1) 检查本机网络与代理/VPN 设置；2) 稍后重试并查看官网公告；3) 持续失败请把完整报错发给开发者排查域名/服务器。',
  },
  {
    id: 'component_missing',
    title: '内置组件缺失或被安全软件隔离',
    severity: 'error',
    re: /adb\.exe|fastboot\.exe|未找到.*(adb|fastboot|python|7z)|is not recognized|command not found|系统找不到指定文件/i,
    advice: '1) 内置 adb/fastboot 可能被杀毒软件误删，去隔离区恢复或重新安装客户端；2) 更新到最新版本或重新解压完整安装包。',
  },
  {
    id: 'scatter',
    title: 'scatter 解析失败',
    severity: 'error',
    re: /scatter.*(失败|错误|解析)|scatter parse|XML.*(错误|异常)|invalid scatter/i,
    advice: '1) 确认 scatter 文件来自对应机型的官方包且未被修改；2) 重新解压镜像包，避免文件损坏；3) 检查路径与文件名编码。',
  },
  {
    id: 'flash',
    title: '刷写 / 写入分区失败',
    severity: 'error',
    re: /写入.*失败|刷写.*(失败|错误|超时)|分区.*(写入|烧录).*失败|write.*fail|flash.*fail|校验失败|checksum/i,
    advice: '1) 确认镜像与分区匹配且镜像未损坏；2) 保证数据线/USB 口稳定，刷写中不要碰设备；3) 重新进入 EDL/Fastboot 后重试；4) 结合日志里的失败分区确认该分区是否必须刷写。',
  },
];

const NOISE_RE = /已请求取消，等待当前数据块收尾|^完成,\s*耗时/;

function tryDecodeBase64(str) {
  try { return Buffer.from(String(str || ''), 'base64').toString('utf8'); } catch (e) { return ''; }
}

function normalizeTemplate(msg) {
  let s = String(msg || '').replace(/\u001b\[[0-9;]*m/g, '');
  s = s.replace(/\d{4}-\d{2}-\d{2}[ T]\d{2}:\d{2}:\d{2}/g, '<time>')
    .replace(/[A-Za-z]:[\\/][^\s，,；;]+/g, '<path>')
    .replace(/COM\d+/gi, 'COM<n>')
    .replace(/0x[0-9a-f]+/gi, '0x<hex>')
    .replace(/\b\d+(?:\.\d+)?\b/g, '<n>')
    .replace(/\s+/g, ' ')
    .trim();
  return s.slice(0, 140);
}

function stripAnsi(s) { return String(s || '').replace(/\u001b\[[0-9;]*m/g, ''); }

function parseTime(str) {
  if (!str) return null;
  const d = new Date(String(str).replace(' ', 'T'));
  return isNaN(d.getTime()) ? null : d;
}

function analyzeClientLog(envelope) {
  const env = envelope || {};
  const meta = (env.meta && typeof env.meta === 'object') ? env.meta : {};
  const rawFiles = Array.isArray(env.files) ? env.files : [];
  const files = [];
  for (const f of rawFiles) {
    const name = String((f && f.name) || '');
    let text = '';
    if (f && typeof f.text === 'string') text = f.text;
    else if (f && typeof f.content === 'string') text = tryDecodeBase64(f.content);
    files.push({ name, text: stripAnsi(text) });
  }

  const LINE_RE = /^\s*\[(\d{4}-\d{2}-\d{2}[ T]\d{2}:\d{2}:\d{2})\]\s*\[([A-Za-z]+)\]\s*(.*)$/;
  const BANNER_RE = /^=+\s*(.+?)\s*=+\s*$/;

  let totalLines = 0, sessions = 0, errors = 0, warns = 0, cancels = 0;
  let firstTime = null, lastTime = null;
  let firstDate = null, lastDate = null;
  const levelCounts = { ERROR: 0, WARN: 0, OK: 0, INFO: 0, TRACE: 0 };
  const clusters = new Map(); // template -> { count, errorCount, sample, firstTime, lastTime, firstIdx, lastIdx, category }
  const timeline = [];
  const pushTimeline = (time, level, text) => {
    const t = String(text || '').replace(/\s+/g, ' ').trim();
    if (!t) return;
    timeline.push({ time: time || '', level: level || 'INFO', text: t.slice(0, 180) });
  };

  let lineIdx = 0;
  for (const f of files) {
    const lines = f.text.split(/\r?\n/);
    for (const rawLine of lines) {
      if (!rawLine.trim()) continue;
      lineIdx++;
      const line = rawLine.replace(/\s+$/, '');
      const banner = line.match(BANNER_RE);
      if (banner) {
        sessions++;
        const mVer = banner[1].match(/KunClient\s+([\w.-]+)/);
        if (mVer && !meta.clientVersion) meta._bannerVersion = mVer[1];
        pushTimeline('', 'SESSION', banner[1]);
        continue;
      }
      const m = line.match(LINE_RE);
      let time = '', level = 'INFO', msg = line;
      if (m) {
        time = m[1].replace(' ', 'T');
        level = String(m[2] || 'INFO').toUpperCase();
        msg = m[3] || '';
      } else {
        // 续行（异常栈等）：归到上一条级别，不单独统计
        continue;
      }
      totalLines++;
      const lvKey = level === 'WARNING' ? 'WARN' : level;
      if (levelCounts[lvKey] !== undefined) levelCounts[lvKey]++;
      const d = parseTime(time);
      if (d) {
        if (!firstTime) firstTime = time;
        lastTime = time;
        if (!firstDate) firstDate = d;
        lastDate = d;
      }
      const isNoise = NOISE_RE.test(msg);
      if (isNoise) {
        if (/已请求取消/.test(msg)) cancels++;
        continue;
      }
      const looksErr = lvKey === 'ERROR' || /\[ERROR\]|错误|失败|异常|未找到|未检测到|拒绝|无法|超时|timeout|failed|error/i.test(msg);
      const looksWarn = lvKey === 'WARN';
      if (!looksErr && !looksWarn) {
        if (lvKey === 'OK' || /握手成功|发现设备|检测到\s*fastboot|开始刷写|刷写完成|写入完成|刷机成功|刷机完成|scatter 解析成功|已连接|登录成功|连接服务器成功|进入.*(EDL|9008|Fastboot)/i.test(msg)) {
          pushTimeline(time, lvKey, msg);
        }
        continue;
      }
      // 归并聚类前先看是否噪声/重复取消等
      const tmpl = normalizeTemplate(msg);
      const isError = looksErr && !looksWarn ? true : (lvKey === 'ERROR' || (!looksWarn && looksErr));
      if (isError) errors++; else warns++;
      const kbHit = KB.find((k) => k.re.test(msg));
      let c = clusters.get(tmpl);
      if (!c) {
        c = {
          template: tmpl, count: 0, errorCount: 0, sample: msg.trim().slice(0, 200),
          firstTime: time, lastTime: time, firstIdx: lineIdx, lastIdx: lineIdx,
          category: kbHit ? kbHit.id : 'other',
        };
        clusters.set(tmpl, c);
      }
      c.count++;
      if (isError) c.errorCount++;
      c.lastTime = time;
      c.lastIdx = lineIdx;
      if (isError) pushTimeline(time, 'ERROR', msg);
    }
  }

  function kbOf(id) { return KB.find((k) => k.id === id) || null; }

  const issues = Array.from(clusters.values()).map((c) => {
    const kb = kbOf(c.category);
    const severity = c.errorCount > 0 ? 'error' : 'warn';
    return {
      id: c.category,
      category: c.category,
      title: kb ? kb.title : (severity === 'error' ? '其他错误：' + c.template.slice(0, 40) : '其他警告：' + c.template.slice(0, 40)),
      severity,
      known: !!kb,
      count: c.count,
      errorCount: c.errorCount,
      sample: c.sample,
      template: c.template,
      firstTime: c.firstTime || '',
      lastTime: c.lastTime || '',
      advice: kb ? kb.advice : '请结合原始日志上下文与用户描述定位；若该问题反复出现，建议补充复现步骤。',
      lastIdx: c.lastIdx,
    };
  });
  // 排序：错误优先、已归类问题优先、次数多优先、最近出现优先
  issues.sort((a, b) => {
    const sev = (b.severity === 'error' ? 1 : 0) - (a.severity === 'error' ? 1 : 0);
    if (sev) return sev;
    const known = (b.known ? 1 : 0) - (a.known ? 1 : 0);
    if (known) return known;
    if (b.count !== a.count) return b.count - a.count;
    return b.lastIdx - a.lastIdx;
  });

  // 同一类问题（同 category）只保留一个聚合条目（把同类别下多个模板的计数合并）
  const merged = [];
  const byCat = new Map();
  for (const it of issues) {
    if (it.category !== 'other' && byCat.has(it.category)) {
      const m = byCat.get(it.category);
      m.count += it.count;
      m.errorCount += it.errorCount;
      if (it.count > m._topCount) { m._topCount = it.count; m.sample = it.sample; m.template = it.template; }
      if (it.lastTime && (!m.lastTime || it.lastTime > m.lastTime)) m.lastTime = it.lastTime;
      if (it.firstTime && (!m.firstTime || it.firstTime < m.firstTime)) m.firstTime = it.firstTime;
      continue;
    }
    const copy = Object.assign({}, it, { _topCount: it.count });
    if (it.category !== 'other') byCat.set(it.category, copy);
    merged.push(copy);
  }
  merged.forEach((m) => { delete m._topCount; delete m.lastIdx; });
  merged.sort((a, b) => {
    const sev = (b.severity === 'error' ? 1 : 0) - (a.severity === 'error' ? 1 : 0);
    if (sev) return sev;
    const known = (b.known ? 1 : 0) - (a.known ? 1 : 0);
    if (known) return known;
    if (b.count !== a.count) return b.count - a.count;
    return String(b.lastTime || '').localeCompare(String(a.lastTime || ''));
  });
  // 合并后重新按最终计数排序
  merged.sort((a, b) => {
    const sev = (b.severity === 'error' ? 1 : 0) - (a.severity === 'error' ? 1 : 0);
    if (sev) return sev;
    const known = (b.known ? 1 : 0) - (a.known ? 1 : 0);
    if (known) return known;
    if (b.count !== a.count) return b.count - a.count;
    return String(b.lastTime || '').localeCompare(String(a.lastTime || ''));
  });

  // 设备/环境信息提取
  const allText = files.map((f) => f.text).join('\n');
  const uniq = (arr, n) => Array.from(new Set(arr)).slice(0, n);
  const chips = uniq((allText.match(/\b(?:MT\d{4}|SM\d{3,4}|SDM\d{3}|MSM\d{3,4}|Dimensity\s*\d{3,4})\b/gi) || []).map((s) => s.toUpperCase()), 3);
  const coms = uniq((allText.match(/COM\d+/gi) || []).map((s) => s.toUpperCase()), 5);
  let missingMax = 0;
  for (const mm of allText.matchAll(/(\d+)\s*个镜像缺失/g)) missingMax = Math.max(missingMax, Number(mm[1]) || 0);
  const hwCode = (allText.match(/HW\s*code\s*(0x[0-9a-f]+)/i) || [])[1] || '';
  const clientVersion = meta.clientVersion || meta._bannerVersion || String(env.build || '') || '';
  const device = [];
  if (clientVersion) device.push({ label: '客户端版本', value: String(clientVersion) + (env.build && String(env.build) !== String(clientVersion) ? `（上传标记 ${env.build}）` : '') });
  if (meta.os || meta.arch) device.push({ label: '系统 / 架构', value: [meta.os, meta.arch].filter(Boolean).join(' · ') });
  if (meta.engineVersion) device.push({ label: 'EDL 引擎', value: String(meta.engineVersion) });
  if (chips.length) device.push({ label: '识别到的芯片', value: chips.join(' / ') });
  if (hwCode) device.push({ label: 'HW code', value: hwCode });
  if (coms.length) device.push({ label: '串口', value: coms.join(' / ') });
  if (missingMax > 0) device.push({ label: '镜像缺失数（最多）', value: String(missingMax) + ' 个' });
  device.push({ label: '文件 / 行数', value: `${files.length} 个文件 · ${totalLines} 行 · ${sessions} 段会话` });

  let durationText = '';
  if (firstDate && lastDate && lastDate.getTime() >= firstDate.getTime()) {
    const mins = Math.round((lastDate.getTime() - firstDate.getTime()) / 60000);
    durationText = mins >= 60 ? `${Math.floor(mins / 60)} 小时 ${mins % 60} 分钟` : `${mins} 分钟`;
  }

  // 结论与摘要
  const top = merged[0] || null;
  let severity = 'ok', headline, summary;
  if (errors > 0 && top) {
    severity = 'error';
    headline = `${top.title}（出现 ${top.count} 次）：${top.sample}`;
    summary = `${top.title} ×${top.count}｜共 ${errors} 条错误 / ${warns} 条警告`;
  } else if (warns > 0 && top) {
    severity = 'warn';
    headline = `${top.title}（出现 ${top.count} 次）：${top.sample}`;
    summary = `${top.title} ×${top.count}｜共 ${warns} 条警告`;
  } else {
    severity = 'ok';
    headline = `未发现明显错误（${totalLines} 行日志，${sessions} 段会话）`;
    summary = `未发现明显错误（${totalLines} 行日志）`;
  }
  const suggestions = [];
  const seenAdvice = new Set();
  for (const it of merged) {
    if (seenAdvice.has(it.advice)) continue;
    seenAdvice.add(it.advice);
    suggestions.push({ title: it.title, advice: it.advice });
    if (suggestions.length >= 4) break;
  }
  if (!suggestions.length) {
    suggestions.push({ title: '未发现明显错误', advice: '如果问题可以复现，请在复现后立即点击「上传日志」并填写问题描述（操作机型、步骤、现象、时间点），便于精确定位。' });
  }
  if (cancels >= 5 && errors === 0) {
    suggestions.push({ title: '大量取消等待刷屏', advice: `日志中有 ${cancels} 条「已请求取消，等待当前数据块收尾…」，说明用户多次点击取消；若刷写卡住，请检查设备连接与 DA 握手，不要反复点取消。` });
  }

  // 关键时刻只保留最后 16 条，错误与成功里程碑都在
  const timelineTail = timeline.slice(-16);
  if (cancels > 0) timelineTail.push({ time: lastTime || '', level: 'WARN', text: `（另有 ${cancels} 条「已请求取消」刷屏已折叠）` });

  return {
    severity,
    headline: headline.slice(0, 240),
    summary: summary.slice(0, 160),
    stats: {
      files: files.length,
      lines: totalLines,
      sessions,
      errors,
      warns,
      cancels,
      firstTime: firstTime || '',
      lastTime: lastTime || '',
      durationText,
      levelCounts,
    },
    issues: merged.slice(0, 12),
    timeline: timelineTail,
    device,
    suggestions,
    meta: {
      note: String(env.note || '').slice(0, 300),
      user: String(meta.username || ''),
      analyzedAt: new Date().toISOString(),
      ruleVersion: '2026-12-31.1',
    },
  };
}

module.exports = { analyzeClientLog, KB };
