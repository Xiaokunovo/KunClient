/**
 * 订阅系统上线部署：本地 _archive/server → 线上 /www/wwwroot/KunClient-server
 *
 * 与 deploy-console.js 同一套做法（tar 打包 → SFTP → 解到 .new → mv 切换），差异：
 *   1. 同时更新 server.js / subscription.js / config.js / package.json 与控制台，
 *      所以是「整目录级」的原子切换：先在远端解到 KunClient-server.new，再 mv 切换。
 *      ⚠️ 线上目录里还有 node_modules / assets / database.sqlite / config.local.json
 *         —— 这些**不在**包里，必须在新目录里保留（用硬链接/复制，绝不覆盖生产数据）。
 *   2. 上线前先备份 database.sqlite（订阅迁移会 ALTER users 表 + 建新表）。
 *   3. 切换后 pm2 restart，然后探测：plans / me(401) / app/version 字段 / 控制台标记。
 *
 * 用法：
 *   node tools/deploy-subscription.js --dry-run   只上传，不动线上
 *   node tools/deploy-subscription.js             部署 + 重启 + 探测
 * 回滚：node tools/deploy-subscription.js --rollback
 */
const { Client } = require('ssh2');
const fs = require('fs');
const os = require('os');
const path = require('path');
const crypto = require('crypto');
const DEPLOY = require('./deploy-config');

const LOCAL_STAGE = process.env.DEPLOY_STAGE ||
  path.resolve(__dirname, '..', 'tmp', 'deploy', 'push');
const REMOTE_BASE = DEPLOY.remoteBase || '/www/wwwroot/KunClient-server';
const KEY = path.join(os.homedir(), '.ssh', 'kunkun_admin_ed25519');
const APP_NAME = process.env.PM2_APP || DEPLOY.pm2Name || 'KunClient-server';
const APP_PORT = Number(process.env.DEPLOY_APP_PORT) || 3000;

const args = new Set(process.argv.slice(2));
const dryRun = args.has('--dry-run');
const rollback = args.has('--rollback');

const stamp = new Date().toISOString().replace(/[-:T]/g, '').slice(0, 14);
const LOCAL_TAR = path.join(os.tmpdir(), `kc-sub-${stamp}.tar.gz`);
const REMOTE_TAR = `/tmp/kc-sub-${stamp}.tar.gz`;
const REMOTE_NEW = `${REMOTE_BASE}.new-${stamp}`;
const REMOTE_BACKUP = `${REMOTE_BASE}.bak-${stamp}`;

function connect() {
  const conn = new Client();
  const auth = fs.existsSync(KEY) ? { privateKey: fs.readFileSync(KEY) } : { password: DEPLOY.password };
  return { conn, opts: { host: DEPLOY.host, port: DEPLOY.port, username: DEPLOY.username, ...auth, readyTimeout: 25000 } };
}

const run = (conn, cmd) => new Promise((resolve, reject) => {
  conn.exec(cmd, (err, stream) => {
    if (err) return reject(err);
    let out = '';
    stream.on('data', (d) => { out += d; });
    stream.stderr.on('data', (d) => { out += d; });
    stream.on('close', (code) => (code === 0 ? resolve(out) : reject(new Error(out || `exit ${code}`))));
  });
});

const sftpOf = (conn) => new Promise((resolve, reject) => conn.sftp((e, s) => (e ? reject(e) : resolve(s))));
const put = (sftp, local, remote) => new Promise((resolve, reject) => sftp.fastPut(local, remote, (e) => (e ? reject(e) : resolve())));

function sha256File(file) {
  return new Promise((resolve, reject) => {
    const h = crypto.createHash('sha256');
    fs.createReadStream(file).on('error', reject).on('data', (d) => h.update(d))
      .on('end', () => resolve(h.digest('hex')));
  });
}

(async () => {
  const { conn, opts } = connect();
  await new Promise((resolve, reject) => { conn.on('ready', resolve).on('error', reject).connect(opts); });
  console.log(`[1/7] 已连接 ${DEPLOY.username}@${DEPLOY.host}`);

  // ── 回滚分支 ─────────────────────────────────────────────────────────────
  if (rollback) {
    const baks = await run(conn, `ls -d ${REMOTE_BASE}.bak-* 2>/dev/null | sort | tail -3`);
    const latest = baks.trim().split('\n').filter(Boolean).pop();
    if (!latest) throw new Error('没有可回滚的备份目录（*.bak-*）');
    console.log(`[回滚] 目标：${latest}`);
    const out = await run(conn, [
      `cd ${REMOTE_BASE}`,
      `rm -rf .rollback-tmp`,
      `mv ${path.basename(REMOTE_BASE)} ${path.basename(REMOTE_BASE)}.failed-${stamp}`,
      `cd ${path.dirname(REMOTE_BASE)}`,
      `mv ${path.basename(latest)} ${path.basename(REMOTE_BASE)}`,
      `cd ${REMOTE_BASE}`,
      `pm2 restart ${APP_NAME} >/dev/null 2>&1`,
      `sleep 3`,
      `curl -s -o /dev/null -w 'HTTP=%{http_code}\\n' http://127.0.0.1:${APP_PORT}/api/subscription/plans`,
    ].join(' && '));
    console.log(out.trim());
    conn.end();
    console.log('\n✅ 已回滚（失败版本保留为 *.failed-' + stamp + '）');
    return;
  }

  // ── 0) 本地包校验 ───────────────────────────────────────────────────────
  if (!fs.existsSync(path.join(LOCAL_STAGE, 'server.js'))) {
    throw new Error(`本地发布目录不存在：${LOCAL_STAGE}（先准备 push/ 目录）`);
  }
  if (!fs.existsSync(path.join(LOCAL_STAGE, 'subscription.js'))) {
    throw new Error('缺少 subscription.js —— 订阅内核必须与 server.js 一起上线');
  }
  console.log(`[2/7] 本地包 ${LOCAL_STAGE}`);

  // ── 1) 远端现状与备份 ───────────────────────────────────────────────────
  const pre = await run(conn, `cd ${REMOTE_BASE} && ls -l server.js database.sqlite 2>&1; node -e "const c=require('./config.local.json');console.log('local_payment=',JSON.stringify(c.payment||{}))" 2>&1`);
  console.log('[3/7] 线上现状：\n' + pre.trim());

  const dbBackup = `${REMOTE_BASE}/database.sqlite.bak-${stamp}`;
  await run(conn, `cp -p ${REMOTE_BASE}/database.sqlite ${dbBackup} && ls -l ${dbBackup}`);
  console.log(`[3/7] 数据库已备份 → ${dbBackup}`);

  // ── 2) 打包上传 ─────────────────────────────────────────────────────────
  const TAR = process.platform === 'win32' ? 'C:/Windows/System32/tar.exe' : 'tar';
  require('child_process').execFileSync(TAR, ['-czf', LOCAL_TAR, '-C', LOCAL_STAGE, '.'], { stdio: 'inherit' });
  const localSha = await sha256File(LOCAL_TAR);
  console.log(`[4/7] 打包 ${path.basename(LOCAL_TAR)} sha256=${localSha.slice(0, 16)}…`);

  const sftp = await sftpOf(conn);
  await put(sftp, LOCAL_TAR, REMOTE_TAR);
  const remoteSha = (await run(conn, `sha256sum ${REMOTE_TAR} | cut -d' ' -f1`)).trim();
  if (remoteSha !== localSha) throw new Error(`上传校验失败 local=${localSha} remote=${remoteSha}`);
  console.log(`[4/7] 上传完成并校验一致`);

  if (dryRun) {
    console.log('[5/7] --dry-run：已停在切换之前，线上未改动');
    conn.end();
    fs.unlinkSync(LOCAL_TAR);
    return;
  }

  // ── 3) 构建新目录：包内容 + 保留生产数据 ────────────────────────────────
  // 🔴 这里**不是**「包里的就是全部」：线上目录还装着发布包不含的东西。
  //    漏一个就会造成整块功能 404 —— 2026-11-11 首次上线就漏了 website/，
  //    官网首页直接 `Cannot GET /`（server.js 的 express.static 指向 ./website）。
  //    规则：凡是「由别处部署/属于运行时数据」的路径，一律从旧目录搬过来。
  const keep = [
    // 生产数据（绝不能被包覆盖）
    'database.sqlite', 'config.local.json', '.runtime', 'logs', 'client-logs',
    // 由 deploy-website.js / deploy-console.js 单独部署的站点与控制台旧版
    'website', 'website.old', 'console.old',
    // 静态资源（738M 工具/驱动/固件，绝不重复上传）
    'assets',
    // 依赖（32M，重复上传毫无意义；package.json 变更时本机 npm install）
    'node_modules', 'lib',
    // 管理后台与杂项
    'admin',
    'README.md', 'config.example.json', '.env.example',
    'farewell-preview.html', 'opensource-preview.html',
    '.send-progress.json',
  ];
  const buildCmd = [
    `cd ${path.dirname(REMOTE_BASE)}`,
    `rm -rf ${REMOTE_NEW} && mkdir -p ${REMOTE_NEW}`,
    `tar xzf ${REMOTE_TAR} -C ${REMOTE_NEW}`,
    ...keep.map((k) => `[ -e ${REMOTE_BASE}/${k} ] && cp -a ${REMOTE_BASE}/${k} ${REMOTE_NEW}/ || true`),
    // 兜底：把旧目录里所有「新目录没有」的条目都搬过来，只补缺、不覆盖包内容。
    // 这样以后线上多出什么目录（或我漏列 keep），也不会再出现整块 404。
    `cd ${REMOTE_BASE} && for k in * .[!.]*; do [ -e "\${k}" ] || continue; [ -e ${REMOTE_NEW}/"\${k}" ] && continue; cp -a "\${k}" ${REMOTE_NEW}/ 2>/dev/null && echo "carried: \${k}"; done`,
    `cd ${REMOTE_NEW}`,
    `test -f server.js && test -f subscription.js && test -f config.js`,
    `node --check server.js && echo CHECK_SERVER_OK`,
    `node --check subscription.js && echo CHECK_SUB_OK`,
    `du -sh . 2>/dev/null | head -1`,
  ].join(' && ');
  const build = await run(conn, buildCmd);
  console.log('[5/7] 新目录已构建：\n' + build.trim());

  // ── 4) 原子切换 ─────────────────────────────────────────────────────────
  const swap = await run(conn, [
    `cd ${path.dirname(REMOTE_BASE)}`,
    `mv ${REMOTE_BASE} ${REMOTE_BACKUP}`,
    `mv ${REMOTE_NEW} ${REMOTE_BASE}`,
    `cd ${REMOTE_BASE}`,
    // 权限：tar 解出来的文件是 0666（umask 000 的 root 打包），
    // 代码要可读、配置与库要仅属主可读 —— 否则任何本地用户都能读到 jwt_secret。
    `chown -R www:www . 2>/dev/null || true`,
    `chmod 644 server.js subscription.js config.js package.json 2>/dev/null || true`,
    `chmod 600 config.local.json database.sqlite 2>/dev/null || true`,
    `echo SWAP_OK`,
  ].join(' && '));
  if (!/SWAP_OK/.test(swap)) throw new Error('切换失败：\n' + swap);
  console.log(`[6/7] 切换完成（旧版保留为 ${path.basename(REMOTE_BACKUP)}）`);

  await run(conn, `rm -f ${REMOTE_TAR}`);

  // ── 5) 重启与探测 ───────────────────────────────────────────────────────
  const restart = await run(conn, [
    `pm2 restart ${APP_NAME} >/dev/null 2>&1 || pm2 start ${REMOTE_BASE}/server.js --name ${APP_NAME}`,
    `sleep 5`,
    `pm2 describe ${APP_NAME} 2>/dev/null | grep -E 'status' | head -2`,
    `pm2 logs ${APP_NAME} --lines 25 --nostream 2>/dev/null | tail -25`,
  ].join('; '));
  console.log('[7/7] 重启与日志：\n' + restart.trim());

  const probe = await run(conn, [
    `echo -n 'home='; curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:${APP_PORT}/`,
    `echo`,
    `echo -n 'plans='; curl -s -o /tmp/p.json -w '%{http_code}' http://127.0.0.1:${APP_PORT}/api/subscription/plans`,
    `grep -o '"code":"[a-z]*"' /tmp/p.json 2>/dev/null | head -3 | tr '\\n' ' '`,
    `echo`,
    `grep -o '"afdian":[a-z]*' /tmp/p.json | head -1`,
    `echo -n 'me='; curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:${APP_PORT}/api/v2/subscription/me`,
    `echo`,
    `echo -n 'version='; curl -s http://127.0.0.1:${APP_PORT}/api/app/version | grep -o '"setupSha256"' | head -1`,
    `echo`,
    `echo -n 'console='; curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:${APP_PORT}/console/`,
    `echo`,
    `echo -n 'console-js='; curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:${APP_PORT}/console/js.v2/views/subscription.js`,
    `echo`,
  ].join('; '));
  console.log('[探测]\n' + probe.trim());

  // 首页必须是 200：website/ 缺失时这里会是 404（2026-11-11 踩过）
  if (!/home=200/.test(probe)) {
    console.error('\n⚠️ 官网首页不是 200 —— 很可能 website/ 没搬进新目录，请立即检查并回滚');
    process.exitCode = 2;
  }

  conn.end();
  fs.unlinkSync(LOCAL_TAR);
  console.log('\n✅ 订阅系统已上线');
})().catch((e) => {
  console.error('❌ 部署失败：', e.message);
  process.exit(1);
});
