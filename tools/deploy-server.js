#!/usr/bin/env node
/**
 * 服务端单文件原子部署：本地 _archive/server/server.js → 线上 server.js
 *
 * 与 deploy-website.js / deploy-console.js 同一套做法（备份 → 上传 → 校验 → 原子替换），
 * 但只动服务端代码两个文件：server.js + lib/humanCheck.js（官网人机检测模块，2026-12-27 起）。
 *   · 服务端代码改动**必须重启进程**才生效（express.static 除外）；
 *   · 数据库、生产配置、website/、console/ 一律不动 —— 只重启，不重新部署整棵目录。
 *
 * 为什么不用 deploy-subscription.js：那个脚本是「订阅内核一起上线」的整包发布，
 * 需要 push/ 目录且会重建整个 remote_base；改一个接口不该走那条路。
 *
 * 用法：
 *   node tools/deploy-server.js              部署 + 重启 + 线上探测
 *   node tools/deploy-server.js --dry-run    只上传，不切换不重启
 *   node tools/deploy-server.js --no-restart 上传并替换，但不重启（仅供调试）
 *
 * 回滚：
 *   node tools/deploy-server.js --rollback
 */
const { Client } = require('ssh2');
const { execFileSync } = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');
const crypto = require('crypto');
const DEPLOY = require('./deploy-config');

const LOCAL_SERVER = (() => {
  for (const rel of ['server/server.js', '_archive/server/server.js']) {
    const p = path.join(__dirname, '..', rel);
    if (fs.existsSync(p)) return p;
  }
  throw new Error('找不到本地 server.js（已试过 server/ 与 _archive/server/）');
})();
const LOCAL_HUMAN_CHECK = (() => {
  for (const rel of ['server/lib/humanCheck.js', '_archive/server/lib/humanCheck.js']) {
    const p = path.join(__dirname, '..', rel);
    if (fs.existsSync(p)) return p;
  }
  throw new Error('找不到本地 lib/humanCheck.js（已试过 server/lib/ 与 _archive/server/lib/）');
})();
const REMOTE_BASE = DEPLOY.remoteBase;
const REMOTE_FILE = path.posix.join(REMOTE_BASE, 'server.js');
const APP_NAME = DEPLOY.pm2Name || 'KunClient-server';
const APP_PORT = Number(process.env.DEPLOY_APP_PORT || DEPLOY.appPort || 3000);
const KEY = path.join(os.homedir(), '.ssh', 'kunkun_admin_ed25519');

const args = new Set(process.argv.slice(2));
const dryRun = args.has('--dry-run');
const noRestart = args.has('--no-restart');
const rollback = args.has('--rollback');

function connect() {
  const conn = new Client();
  const auth = fs.existsSync(KEY) ? { privateKey: fs.readFileSync(KEY) } : { password: DEPLOY.password };
  return { conn, connectOptions: {
    host: DEPLOY.host, port: DEPLOY.port, username: DEPLOY.username,
    ...auth, readyTimeout: 20000,
  } };
}

function run(conn, cmd) {
  return new Promise((resolve, reject) => {
    conn.exec(cmd, (err, stream) => {
      if (err) return reject(err);
      let out = '';
      stream.on('data', (d) => { out += d; });
      stream.stderr.on('data', (d) => { out += d; });
      stream.on('close', (code) => (code === 0 ? resolve(out) : reject(new Error(out || `exit ${code}`))));
    });
  });
}

function sftpOf(conn) {
  return new Promise((resolve, reject) => conn.sftp((e, s) => (e ? reject(e) : resolve(s))));
}

function put(sftp, local, remote) {
  return new Promise((resolve, reject) => sftp.fastPut(local, remote, (e) => (e ? reject(e) : resolve())));
}

function sha256File(p) {
  return crypto.createHash('sha256').update(fs.readFileSync(p)).digest('hex');
}

(async () => {
  // ── 回滚 ──────────────────────────────────────────────────────────────
  if (rollback) {
    const { conn, connectOptions } = connect();
    await new Promise((res, rej) => conn.on('ready', res).on('error', rej).connect(connectOptions));
    const out = await run(conn, [
      `cd ${REMOTE_BASE}`,
      'ls -1t server.js.bak-* 2>/dev/null | head -1',
    ].join(' && '));
    const bak = out.trim().split('\n').pop();
    if (!bak || !bak.includes('server.js.bak-')) throw new Error('找不到 server.js 备份，无法回滚');
    // 人机检测模块一并回滚（有备份才回滚；旧部署没有这个文件时跳过）。
    const humanBak = (await run(conn, `ls -1t ${REMOTE_BASE}/lib/humanCheck.js.bak-* 2>/dev/null | head -1`)).trim();
    const humanRollback = humanBak.includes('humanCheck.js.bak-')
      ? `cp -p ${humanBak} ${REMOTE_BASE}/lib/humanCheck.js && echo HUMAN_ROLLBACK_OK`
      : 'echo HUMAN_ROLLBACK_SKIPPED';
    await run(conn, `cd ${REMOTE_BASE} && cp -p ${bak} server.js && node --check server.js && pm2 restart ${APP_NAME} >/dev/null 2>&1 && sleep 3 && curl -s -o /dev/null -w 'HTTP=%{http_code}\\n' http://127.0.0.1:${APP_PORT}/api/app/version`);
    await run(conn, humanRollback);
    conn.end();
    console.log(`✅ 已回滚到 ${bak}\n${out.trim()}`);
    return;
  }

  // ── 本地语法自检 ────────────────────────────────────────────────────────
  // 上线前先在本地过一遍 node --check，别把语法错误传到线上。
  try {
    execFileSync(process.execPath, ['--check', LOCAL_SERVER], { stdio: 'pipe' });
  } catch (e) {
    throw new Error('本地 server.js 语法检查失败：\n' + (e.stderr || e.message).toString());
  }
  console.log('[1/5] 本地语法检查通过');

  const stamp = new Date().toISOString().replace(/[-:T]/g, '').slice(0, 14);
  const localTar = path.join(os.tmpdir(), `kc-server-${stamp}.tar.gz`);
  const remoteTar = `/tmp/kc-server-${stamp}.tar.gz`;

  const { conn, connectOptions } = connect();
  await new Promise((res, rej) => conn.on('ready', res).on('error', rej).connect(connectOptions));
  console.log(`[2/5] 已连接 ${DEPLOY.username}@${DEPLOY.host}`);

  // ── 备份 + 上传 ────────────────────────────────────────────────────────
  const backup = `${REMOTE_FILE}.bak-${stamp}`;
  await run(conn, `cp -p ${REMOTE_FILE} ${backup} && ls -l ${backup}`);
  console.log(`[3/5] 线上 server.js 已备份 → ${path.basename(backup)}`);
  // 人机检测模块也有备份（可能不存在：首次部署前线上没有这个文件）。
  const humanBackup = `${REMOTE_BASE}/lib/humanCheck.js.bak-${stamp}`;
  await run(conn, `if [ -f ${REMOTE_BASE}/lib/humanCheck.js ]; then cp -p ${REMOTE_BASE}/lib/humanCheck.js ${humanBackup}; else echo NO_LIB_BACKUP; fi`);

  const TAR = process.platform === 'win32' ? 'C:/Windows/System32/tar.exe' : 'tar';
  // 打包 server.js 与 lib/humanCheck.js（路径相对 server 目录，解出来就是同布局）
  const localDir = path.dirname(LOCAL_SERVER);
  const localName = path.basename(LOCAL_SERVER);
  const humanName = path.relative(localDir, LOCAL_HUMAN_CHECK).split('\\').join('/');
  if (!humanName.startsWith('lib/')) throw new Error('humanCheck.js 必须位于 server 目录的 lib/ 下');
  execFileSync(TAR, ['-czf', localTar, '-C', localDir, localName, humanName], { stdio: 'pipe' });
  const localSha = sha256File(localTar);
  const sftp = await sftpOf(conn);
  await put(sftp, localTar, remoteTar);
  const remoteSha = (await run(conn, `sha256sum ${remoteTar} | cut -d' ' -f1`)).trim();
  if (remoteSha !== localSha) throw new Error(`上传校验失败 local=${localSha} remote=${remoteSha}`);
  console.log(`[4/5] 上传完成并校验一致（sha256 ${localSha.slice(0, 16)}…）`);

  if (dryRun) {
    console.log('[5/5] --dry-run：已停在切换之前，线上未改动');
    conn.end();
    fs.unlinkSync(localTar);
    return;
  }

  // ── 原子替换 + 重启 ────────────────────────────────────────────────────
  // 顺序：先把 lib/humanCheck.js 放到位，再换 server.js —— 中途失败时线上还是旧组合，
  // 不会出现「新 server.js require 不到旧目录里没有的模块」而拒绝启动。
  const swap = await run(conn, [
    `cd ${REMOTE_BASE}`,
    `tar xzf ${remoteTar} -C /tmp/`,
    `node --check /tmp/${localName} && echo SYNTAX_OK`,
    `node --check /tmp/${humanName} && echo HUMAN_SYNTAX_OK`,
    `mkdir -p ${REMOTE_BASE}/lib`,
    `cp /tmp/${humanName} ${REMOTE_BASE}/lib/humanCheck.js.new && chown www:www ${REMOTE_BASE}/lib/humanCheck.js.new && chmod 644 ${REMOTE_BASE}/lib/humanCheck.js.new`,
    `mv ${REMOTE_BASE}/lib/humanCheck.js.new ${REMOTE_BASE}/lib/humanCheck.js && echo HUMAN_SWAP_OK`,
    `cp /tmp/${localName} ${REMOTE_FILE}.new && chown www:www ${REMOTE_FILE}.new && chmod 644 ${REMOTE_FILE}.new`,
    `mv ${REMOTE_FILE}.new ${REMOTE_FILE}`,
    'echo SWAP_OK',
  ].join(' && '));
  if (!/SYNTAX_OK/.test(swap) || !/HUMAN_SYNTAX_OK/.test(swap) || !/HUMAN_SWAP_OK/.test(swap) || !/SWAP_OK/.test(swap)) {
    throw new Error('切换失败：\n' + swap);
  }
  console.log('[5/5] server.js 已原子替换');

  if (noRestart) {
    console.log('     --no-restart：未重启进程（新代码要重启才生效）');
  } else {
    const rs = await run(conn, [
      `cd ${REMOTE_BASE}`,
      `pm2 restart ${APP_NAME} >/dev/null 2>&1`,
      'sleep 4',
      `curl -s -o /dev/null -w 'version=%{http_code}\\n' http://127.0.0.1:${APP_PORT}/api/app/version`,
      `curl -s -o /dev/null -w 'flash_client=%{http_code}\\n' http://127.0.0.1:${APP_PORT}/api/client/flash-records`,
      `curl -s -o /dev/null -w 'flash_admin=%{http_code}\\n' http://127.0.0.1:${APP_PORT}/api/admin/flash-records`,
      `pm2 list | grep ${APP_NAME}`,
    ].join(' && '));
    console.log(rs.trim());
    // 未登录访问管理端应 401/403（说明路由已挂上并走了鉴权），而不是 404
    if (!/flash_client=401/.test(rs)) {
      console.warn('     ⚠ flash_client 不是 401 —— 检查 flash-records 路由是否挂上');
    }
  }

  await run(conn, `rm -f ${remoteTar}`);
  conn.end();
  fs.unlinkSync(localTar);
  console.log('\n✅ 服务端已上线');
})().catch((e) => {
  console.error('❌ 部署失败：', e.message);
  process.exit(1);
});
