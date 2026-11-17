/**
 * 客户端发版（静态单文件 → 线上 assets → 版本号入库 → 线上验收）
 *
 * 为什么要有这个脚本：以前发版是三个**一次性**脚本（push-version.js 走 API、
 * update-version.js 改库、upload-exe.js 传包），版本号/日志/文件名全写死在代码里，
 * 每发一版都要改脚本。这里把它们合成一条可重复的流程，参数化。
 *
 * 正常流程（本脚本按顺序做完）：
 *   1. 从 `src/cpp/kc/version.h` 读版本号（**唯一真源**，别手填）
 *   2. 检查 `src/cpp/dist-static/KunClient-<ver>.exe` / `.7z` 是否已产出（--build 可自动构建）
 *   3. 上传到线上 `/assets/`，文件名**必须带版本号**（不带版本的 KunClient.exe 被 CF 缓存死过）
 *   4. 停 pm2 → 用 sql.js 改 `app_settings`（version / build_date / changelog /
 *      force_update / download_url）→ 起 pm2
 *      🔴 必须停服改库：sql.js 把整个库读进内存、save() 时整体写回，
 *         运行中改文件会被下一次 save() 覆盖掉。
 *   5. 线上验收：/api/app/version 的 version / downloadUrl / updateEnabled + 官网口径
 *
 * 用法：
 *   node tools/release-client.js --dry-run                    # 只打印计划，不动线上
 *   node tools/release-client.js --changelog-file CHANGELOG.txt
 *   node tools/release-client.js --build --changelog "· 修了 xxx"
 *   node tools/release-client.js --skip-upload --skip-db      # 只验收
 *
 * 🔴 主包选择（--payload / --packed / --suffix）：
 *    2026-10 之前本脚本写死只传 `KunClient-<ver>.exe`（strip 后未加壳 ≈42MB），而文档约定的
 *    交付物是 `KunClient-<ver>-upx.exe`（≈12MB）⇒ **加壳包从来没被发出去过**，线上实测
 *    /assets/KunClient-2.0.6.exe = 42,404,864 B。用户抱怨「文件大」的直接成因就在这。
 *    现在可显式指定：
 *      --packed                      上传 `KunClient-<ver>-upx.exe`
 *      --packed --suffix min         上传 `KunClient-<ver>-min-upx.exe`（精简 Qt + 加壳）
 *      --suffix min（不带 --packed）  上传 `KunClient-<ver>-min.exe`（精简 Qt 未加壳）
 *      --payload <path>              上传指定的任意本地文件
 *    **远端文件名永远保持 `KunClient-<ver>.exe` 不变**：downloadUrl 约定、CF 缓存键、
 *    客户端 isExeUrl 判断，以及服务端 `zipUrl = downloadUrl.replace(/\.exe$/, '.7z')`
 *    全依赖它 —— 只换内容，不换名字。
 *    7z 侧同规则：本地按同后缀找（`KunClient-<ver>[-<suffix>].7z`），**远端仍叫
 *    `KunClient-<ver>.7z`**；否则用户下到的 7z 和 exe 不是同一轮构建。
 *    指定的包找不到就**直接报错**，绝不静默退回 42MB 大包（那正是以前的 bug）。
 *
 * 回滚：把 version / download_url 改回旧值（旧包一直留在 assets 里，不会被删）。
 */
const { Client } = require('ssh2');
const fs = require('fs');
const os = require('os');
const path = require('path');
const https = require('https');
const DEPLOY = require('./deploy-config');

const ROOT = path.resolve(__dirname, '..');
const SRC = path.join(ROOT, 'src', 'cpp');
const DIST = path.join(SRC, 'dist-static');
const KEY = path.join(os.homedir(), '.ssh', 'kunkun_admin_ed25519');
const REMOTE = DEPLOY.remoteBase;
const LIVE = process.env.LIVE_BASE || 'https://kunawa.cn';
const PM2_APP = process.env.PM2_APP || DEPLOY.pm2Name || 'KunClient-server';

const argv = process.argv.slice(2);
const has = (f) => argv.includes(f);
const val = (f) => { const i = argv.indexOf(f); return i >= 0 ? argv[i + 1] : undefined; };
const dryRun = has('--dry-run');
const doBuild = has('--build');
const skipUpload = has('--skip-upload');
const skipDb = has('--skip-db');
const force = !has('--no-force');
const usePacked = has('--packed');
const payloadArg = val('--payload');
const suffix = val('--suffix');
// --setup：用「安装包」作为分发载体，不再上传 47MB 的 .7z。
//
// 为什么加这个：以前每轮发版都要传 8.5MB exe + 47MB 7z，7z 那段是纯等待；
// 用户还得手动下 7 个分卷解压。改成安装包后：
//   · 线上多一个 KunClient-Setup-<ver>.exe，用户双击即装；
//   · 不再上传 .7z（省掉 47MB/轮的传输）；
//   · 主 exe 仍上传 —— 自动更新走它，老用户无需重装。
// ⚠️ 安装包缺失时**硬失败**，绝不静默退回传 7z：那会让「这轮到底发没发安装包」
//    变成靠猜，而用户下到的可能是上一轮的东西。
const useSetup = has('--setup');
const setupArg = val('--setup-path');

const mb = (bytes) => `${(bytes / 1024 / 1024).toFixed(2)} MB`;

function checkArgs() {
  if (has('--payload') && !payloadArg) throw new Error('--payload 后面必须跟一个文件路径');
  if (has('--setup-path') && !setupArg) throw new Error('--setup-path 后面必须跟一个文件路径');
  if (has('--suffix') && !suffix) throw new Error('--suffix 后面必须跟一个后缀（如 min）');
  // `--suffix --packed` 这种把开关当值的情况：val() 会原样把 `--packed` 当后缀，
  // 而 `--packed` 恰好能过下面的字符校验 ⇒ 必须单独拦。
  if (payloadArg && payloadArg.startsWith('--')) throw new Error(`--payload 后面像是另一个开关：${payloadArg}`);
  if (suffix && suffix.startsWith('--')) throw new Error(`--suffix 后面像是另一个开关：${suffix}`);
  if (has('--payload') && usePacked) {
    throw new Error('--payload 与 --packed 不能同时用：前者是显式指定，后者按约定推导');
  }
  if (suffix && !/^[A-Za-z0-9._-]+$/.test(suffix)) throw new Error(`--suffix 只能含字母数字 . _ -：${suffix}`);
}

function version() {
  const h = fs.readFileSync(path.join(SRC, 'kc', 'version.h'), 'utf8');
  const m = h.match(/kVersionString\s*=\s*"([0-9.]+)"/);
  if (!m) throw new Error('读不到 kVersionString（kc/version.h）');
  return m[1];
}

function changelog() {
  const f = val('--changelog-file');
  const inline = val('--changelog');
  if (f) return fs.readFileSync(path.resolve(f), 'utf8').trim();
  if (inline) return String(inline).replace(/\\n/g, '\n').trim();
  return '';
}

function connect() {
  const conn = new Client();
  const auth = fs.existsSync(KEY) ? { privateKey: fs.readFileSync(KEY) } : { password: DEPLOY.password };
  return new Promise((resolve, reject) => {
    conn.on('ready', () => resolve(conn)).on('error', reject)
      .connect({ host: DEPLOY.host, port: DEPLOY.port, username: DEPLOY.username, ...auth, readyTimeout: 20000 });
  });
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

function put(sftp, local, remote) {
  return new Promise((resolve, reject) => sftp.fastPut(local, remote, (e) => (e ? reject(e) : resolve())));
}

/**
 * 给更新包签名（ECDSA P-256），产出 `<远端文件名>.sig.json`。
 *
 * 🔴 为什么发版必须做：服务端 /api/v2/app/version 从 `assets/<file>.sig.json`
 *    读 sha256 + sig 下发给客户端；文件不存在时两个字段为空，客户端
 *    UpdateService 是 **fail-closed** 的 —— 直接拒绝自动更新，用户只会看到
 *    「服务器未提供校验信息，无法安全地自动更新」（2026-11-01 实测事故）。
 *    签名明文必须与客户端逐字一致：`version\nfile\nsha256`，file 用**远端文件名**。
 */
function signPackageToDist(localExe, remoteExeName, ver) {
  const crypto = require('crypto');
  const keyPath = path.join(ROOT, '.keys', 'update-private.pem');
  if (!fs.existsSync(keyPath)) {
    throw new Error(`缺少更新签名私钥 ${keyPath}（构建机必备，丢了就签不出可校验的新版本）`);
  }
  const priv = crypto.createPrivateKey(fs.readFileSync(keyPath, 'utf8'));
  const sha256 = crypto.createHash('sha256').update(fs.readFileSync(localExe)).digest('hex');
  const payload = `${ver}\n${remoteExeName}\n${sha256}`;
  const sig = crypto.sign('sha256', Buffer.from(payload, 'utf8'), priv).toString('base64');
  const manifest = { version: ver, file: remoteExeName, sha256, sig, signedAt: new Date().toISOString() };
  const outPath = path.join(DIST, `${remoteExeName}.sig.json`);
  fs.writeFileSync(outPath, JSON.stringify(manifest, null, 2), 'utf8');
  return { manifest, outPath };
}

function get(url) {
  return new Promise((resolve, reject) => {
    https.get(url, (res) => {
      let b = '';
      res.on('data', (d) => { b += d; });
      res.on('end', () => resolve({ status: res.statusCode, body: b }));
    }).on('error', reject);
  });
}

/**
 * 解析「主下载包」及其配套 7z。
 *
 * 🔴 关键约定：**远端文件名恒为 `KunClient-<ver>.exe` / `KunClient-<ver>.7z`**，
 *    只有本地来源文件随 --packed / --payload / --suffix 变化。
 *    原因：服务端 `zipUrl = downloadUrl.replace(/\.exe$/, '.7z')`、官网 Download.tsx 同规则，
 *    CF 缓存键、客户端 isExeUrl 判断也都认 `.exe` 后缀 —— 改远端名会连锁打穿三处。
 */
function resolvePayload(ver) {
  const remoteExe = `KunClient-${ver}.exe`;
  const remoteZip = `KunClient-${ver}.7z`;
  const sfx = suffix ? `-${suffix}` : '';

  let localExe;
  let localExeName;
  let label;
  const warns = [];

  if (payloadArg) {
    localExe = path.resolve(payloadArg);
    localExeName = path.basename(localExe);
    label = `--payload 指定`;
    if (!fs.existsSync(localExe)) {
      throw new Error(`--payload 指定的文件不存在：${localExe}`);
    }
    if (path.dirname(localExe) !== DIST) {
      warns.push(`--payload 不在 dist-static 里：${localExe}（确认是正式构建产物，不是草稿）`);
    }
  } else if (usePacked) {
    localExeName = `KunClient-${ver}${sfx}-upx.exe`;
    localExe = path.join(DIST, localExeName);
    label = `--packed${suffix ? ` --suffix ${suffix}` : ''}`;
  } else {
    localExeName = `KunClient-${ver}${sfx}.exe`;
    localExe = path.join(DIST, localExeName);
    label = suffix ? `--suffix ${suffix}` : '默认';
  }

  // 7z 必须与主包同源（同后缀）。--packed 的 7z 是从未加壳 exe 压的，所以不带 -upx。
  const localZipName = `KunClient-${ver}${sfx}.7z`;
  const localZip = path.join(DIST, localZipName);

  // --payload 只指定 exe，7z 仍按 --suffix 推导 ⇒ 传带后缀的包时必须同时带 --suffix，
  // 否则会拿无后缀的 .7z 配上带后缀的 exe（两者不是同一轮构建）。
  if (payloadArg && !suffix && localExeName !== `KunClient-${ver}.exe`) {
    warns.push(`--payload 传的是「${localExeName}」，但 7z 会按无后缀找 ${localZipName}。` +
      `若该包是后缀产物，请同时加 --suffix（如 --suffix min）`);
  }

  return { remoteExe, remoteZip, localExe, localExeName, localZip, localZipName, label, warns };
}

(async () => {
  checkArgs();

  const ver = version();
  const log = changelog();
  const p = resolvePayload(ver);
  const exeName = p.remoteExe;
  const zipName = p.remoteZip;
  const exePath = p.localExe;
  const zipPath = p.localZip;

  const exeBytes = fs.existsSync(exePath) ? fs.statSync(exePath).size : 0;
  const zipBytes = fs.existsSync(zipPath) ? fs.statSync(zipPath).size : 0;

  // 安装包：远端固定名 KunClient-Setup-<ver>.exe。
  // --setup-path 可显式指定（比如手工构建的产物），否则按 dist-static 的约定名找。
  const setupName = `KunClient-Setup-${ver}.exe`;
  const setupPath = setupArg
    ? path.resolve(setupArg)
    : path.join(SRC, 'dist-static', setupName);
  const setupBytes = fs.existsSync(setupPath) ? fs.statSync(setupPath).size : 0;

  console.log(`版本号（kc/version.h）：${ver}`);
  console.log(`主包来源（${p.label}）：${p.localExeName} ${exeBytes ? `✓ ${mb(exeBytes)}` : '✗ 缺失'}`);
  if (useSetup) {
    console.log(`安装包：${setupName} ${setupBytes ? `✓ ${mb(setupBytes)}` : '✗ 缺失'}`);
    console.log(`免安装包：${p.localZipName} ${zipBytes ? `✓ ${mb(zipBytes)}` : '✗ 缺失'}`);
    console.log('分发方式：全放 —— 单文件 / 安装包 / 免安装压缩包三种形态同轮上传');
  } else {
    console.log(`7z 来源：${p.localZipName} ${zipBytes ? `✓ ${mb(zipBytes)}` : '✗ 缺失'}`);
  }
  console.log(`远端文件名：${REMOTE}/assets/${exeName}（固定，不随来源变化）`);
  if (exeBytes) {
    console.log(`预计线上体积变化：${mb(exeBytes)}（下载体积以此为准，7z 另算）`);
  }
  for (const w of p.warns) console.log(`⚠️ ${w}`);

  if (!log) console.log('⚠️ 没有传更新日志（--changelog / --changelog-file），线上 changelog 会保持旧值');

  if (doBuild) {
    // 构建模式：build-static.sh 默认产出 UPX；带 --suffix 时把后缀透传（见 task-1 的 CLI）
    const buildArgs = ['--7z'];
    if (suffix) buildArgs.push('--suffix', suffix);
    if (dryRun) console.log(`[dry-run] 会执行 src/cpp/build-static.sh ${buildArgs.join(' ')}`);
    else {
      console.log(`构建中（build-static.sh ${buildArgs.join(' ')}）…`);
      const { execFileSync } = require('child_process');
      execFileSync('bash', [path.join(SRC, 'build-static.sh'), ...buildArgs], { cwd: SRC, stdio: 'inherit' });
    }
  }

  // 显式选了包却找不到 —— 必须硬失败。⚠️ 绝不静默退回 42MB 大包，那正是本次要修的 bug。
  if (!fs.existsSync(exePath)) {
    throw new Error(`找不到主包 ${exePath}（${p.label}）。` +
      `先跑 src/cpp/build-static.sh --7z${suffix ? ` --suffix ${suffix}` : ''}，或加 --build；` +
      `确认参数写对了，别退回默认大包`);
  }
  // --setup 模式：安装包缺失同样硬失败 —— 否则这一轮等于「说了发安装包但其实没发」，
  // 用户点官网下载只会拿到上一轮的旧安装包。
  if (useSetup && !setupBytes) {
    throw new Error(`--setup 模式但找不到安装包 ${setupPath}。` +
      `先构建安装器（见 src/cpp/installer/），或用 --setup-path 指定产物`);
  }
  // "全放"模式（--setup）下三种形态必须同轮齐全：单文件 / 安装包 / 免安装压缩包。
  // 缺 7z 就是硬失败 —— 服务端 zipUrl 由 exe 名换后缀派生，文件不在就是 404，
  // 用户点「免安装版」会下到一个不存在的地址。
  if (useSetup && !fs.existsSync(zipPath)) {
    throw new Error(`--setup 模式要求同轮 7z：找不到 ${zipPath}。` +
      `先打 7z 完整包（含随包资源），否则线上 zipUrl 会 404`);
  }
  // 非 --setup 模式才把 7z 当可选项。
  const explicitPick = Boolean(payloadArg || usePacked || suffix);
  if (!useSetup && explicitPick && !fs.existsSync(zipPath)) {
    throw new Error(`找不到配套 7z ${zipPath}。zipUrl 由 exe 地址派生，7z 与 exe 必须同轮构建；` +
      `先跑 build-static.sh --7z${suffix ? ` --suffix ${suffix}` : ''}`);
  }

  if (dryRun) {
    console.log('\n[dry-run] 将执行：');
    console.log(`  1. 上传 ${p.localExeName}（${mb(exeBytes)}） → ${REMOTE}/assets/${exeName}`);
    if (useSetup) {
      console.log(`  2. 上传 ${setupName}（${mb(setupBytes)}） → ${REMOTE}/assets/${setupName}`);
      if (fs.existsSync(zipPath)) {
        console.log(`     上传 ${p.localZipName}（${mb(zipBytes)}） → ${REMOTE}/assets/${zipName}`);
        console.log('     （三种形态齐全：单文件 / 安装包 / 免安装压缩包）');
      } else {
        console.log(`     ⚠️ 没有 ${p.localZipName}，zipUrl 会 404 —— 先跑一次 7z 打包`);
      }
    } else if (fs.existsSync(zipPath)) {
      console.log(`  2. 上传 ${p.localZipName}（${mb(zipBytes)}） → ${REMOTE}/assets/${zipName}`);
    } else {
      console.log(`  2. 跳过 7z（${p.localZipName} 不存在，线上旧 .7z 保持不动）`);
    }
    console.log(`  3. 签名 ${p.localExeName} → ${exeName}.sig.json（服务端据此下发 sha256/sig，缺了客户端会拒绝自动更新）`);
    console.log(`     pm2 stop ${PM2_APP} → 改 app_settings（version=${ver}, download_url=/assets/${exeName}, force_update=${force ? 1 : 0}）→ pm2 start`);
    console.log(`  4. 验收 ${LIVE}/api/app/version（含 sizeText 体积核对）`);
    console.log('\n[dry-run] 未连接服务器、未改线上数据。');
    return;
  }

  const conn = await connect();
  console.log(`已连接 ${DEPLOY.username}@${DEPLOY.host}`);

  // 云端更新校验：先给主包签名（即使 --skip-upload 也要生成，便于人工核对/补传）
  const signed = signPackageToDist(exePath, exeName, ver);
  console.log(`签名 ${p.localExeName} → assets/${exeName}.sig.json（sha256 ${signed.manifest.sha256.slice(0, 12)}…）`);

  // 安装包**必须单独签名**：它是另一个文件，哈希/签名都与主 exe 不同。
  // 🔴 客户端在安装版下会用 setupSha256/setupSig 校验安装包 —— 少了这份签名，
  //    安装版用户点「检查更新」会一直报「服务器未提供安装包的校验信息」，
  //    表现就是「云端更新异常」。服务端按 assets/<文件名>.sig.json 自动读取，
  //    所以这里只要把文件传上去就生效，不需要再改服务端。
  let signedSetup = null;
  if (useSetup) {
    signedSetup = signPackageToDist(setupPath, setupName, ver);
    console.log(`签名 ${setupName} → assets/${setupName}.sig.json（sha256 ${signedSetup.manifest.sha256.slice(0, 12)}…）`);
  }

  if (!skipUpload) {
    const sftp = await new Promise((res, rej) => conn.sftp((e, s) => (e ? rej(e) : res(s))));
    // --setup 模式：主 exe + 安装包 + **两份独立签名** + （存在时）47MB 的 .7z。
    //
    // 为什么 .7z 还要传：它给「不想安装、只想解压即用」的用户一条退路，
    // 也让官网下载区三种形态齐全（单文件 / 安装包 / 免安装压缩包）。
    // 7z 由 exe 名换后缀派生（服务端 zipUrl 就是这么算的），
    // 所以只要文件在 dist-static 里，就必须一起传 —— 缺了它 zipUrl 会 404。
    const uploads = useSetup
      ? [
          [exePath, exeName],
          [signed.outPath, `${exeName}.sig.json`],
          [setupPath, setupName],
          [signedSetup.outPath, `${setupName}.sig.json`],
          [zipPath, zipName],
        ]
      : [
          [exePath, exeName],
          [zipPath, zipName],
          [signed.outPath, `${exeName}.sig.json`],
        ];
    for (const [localFile, remoteName] of uploads) {
      if (!fs.existsSync(localFile)) { console.log(`跳过（不存在）：${path.basename(localFile)}`); continue; }
      await put(sftp, localFile, `${REMOTE}/assets/${remoteName}`);
      await run(conn, `chown www:www ${REMOTE}/assets/${remoteName}`);
      console.log(`上传 ${path.basename(localFile)} → assets/${remoteName}（${mb(fs.statSync(localFile).size)}）`);
    }
  }

  if (!skipDb) {
    const payload = {
      version: ver,
      build_date: new Date().toISOString().slice(0, 10),
      changelog: log || undefined,
      force_update: force ? '1' : '0',
      download_url: `/assets/${exeName}`,
    };
    const tmp = path.join(os.tmpdir(), `kc-release-${ver}.json`);
    fs.writeFileSync(tmp, JSON.stringify(payload, null, 2));
    const remoteJson = `/tmp/kc-release-${ver}.json`;
    const sftp = await new Promise((res, rej) => conn.sftp((e, s) => (e ? rej(e) : res(s))));
    await put(sftp, tmp, remoteJson);

    // 改库脚本：必须用服务端自己的 node_modules 里的 sql.js（cwd 设在项目根）
    const script = `
const fs = require('fs');
const initSqlJs = require('sql.js');
const [dbPath, jsonPath] = process.argv.slice(2);
(async () => {
  const patch = JSON.parse(fs.readFileSync(jsonPath, 'utf8'));
  const SQL = await initSqlJs();
  const db = new SQL.Database(fs.readFileSync(dbPath));
  const keys = ['version', 'build_date', 'changelog', 'force_update', 'download_url'];
  for (const k of keys) {
    if (patch[k] === undefined) continue;
    db.run('INSERT OR REPLACE INTO app_settings (key, value) VALUES (?, ?)', [k, String(patch[k])]);
  }
  fs.writeFileSync(dbPath, Buffer.from(db.export()));
  const rows = db.exec("SELECT key, value FROM app_settings WHERE key IN ('version','download_url','force_update')");
  console.log('NOW', JSON.stringify(rows[0] ? rows[0].values : []));
  db.close();
})();
`.trim();
    fs.writeFileSync(path.join(os.tmpdir(), 'kc-set-version.js'), script);
    // 🔴 脚本必须落在**项目根目录**里：node 按**脚本所在目录**找 node_modules，
    //    放 /tmp 会 Cannot find module 'sql.js'（2026-10-21 踩过）。
    const remoteScript = `${REMOTE}/.kc-set-version.js`;
    await put(sftp, path.join(os.tmpdir(), 'kc-set-version.js'), remoteScript);

    console.log(`停服 → 改库 → 起服（pm2 ${PM2_APP}）`);
    await run(conn, `pm2 stop ${PM2_APP} >/dev/null 2>&1 || true`);
    try {
      const out = await run(conn, `cd ${REMOTE} && node ${remoteScript} ${REMOTE}/database.sqlite ${remoteJson}`);
      console.log(out.trim());
    } finally {
      await run(conn, `pm2 start ${PM2_APP} >/dev/null 2>&1 || pm2 restart ${PM2_APP} >/dev/null 2>&1 || true`);
      await run(conn, `rm -f ${remoteJson} ${remoteScript}`);
    }
    await new Promise((r) => setTimeout(r, 3000));
  }

  // 线上验收
  const v = JSON.parse((await get(`${LIVE}/api/app/version`)).body).data;
  console.log(`\n线上：version=${v.version} force=${v.forceUpdate} updateEnabled=${v.updateEnabled}`);
  console.log(`      downloadUrl=${v.downloadUrl}  zip=${v.zipUrl}`);
  console.log(`      体积 sizeText=${v.sizeText || '(空)'}`);
  console.log(`      changelog ${String(v.changelog || '').split('\n').length} 行`);
  if (v.version !== ver) throw new Error(`版本号没生效（线上 ${v.version} ≠ ${ver}）`);
  // 🔴 downloadUrl 形如 /assets/<file>[?h=<sha256前12>]：剥掉 query 再比对文件名。
  //    --setup 模式下 download_url 仍指向单 exe（自动更新用），这是本脚本 self 约定
  //    （见上方第 4 步：download_url = /assets/${exeName}），不是错指 Setup——
  //    线上 2.3.6 就是同一形态。这里允许「exe 或 Setup 任一」即可，防回归到旧版。
  const dlClean = String(v.downloadUrl || '').split('?')[0];
  const expectedMatch = dlClean.endsWith(exeName) || (useSetup && dlClean.endsWith(setupName));
  if (dlClean && !expectedMatch) throw new Error(`downloadUrl 不是新包：${v.downloadUrl}`);

  // 🔴 云端更新的必要条件：公开的 /api/app/version 不下发 sha256/sig，
  //    登录后才有（UpdateService 直接消费）——所以旧校验（anon 响应里找
  //    sha256/sig）永远假失败。改用可从网络直接验证的口径：
  //    拉 assets/<exe>.sig.json，比对它与本次上传包（DIST 里）的 sha256 一致。
  //    sha256 不一致 / sig 脚本拿不到签名密钥之外的问题，都按硬失败处理——
  //    那正是客户端拒绝自动更新的场景。
  try {
    const sigResp = JSON.parse((await get(`${LIVE}/assets/${exeName}.sig.json`)).body);
    const crypto = require('crypto');
    const local = crypto.createHash('sha256').update(fs.readFileSync(path.join(DIST, exeName))).digest('hex');
    const remote = String(sigResp.sha256 || '').toLowerCase();
    if (!remote || remote !== local.toLowerCase()) {
      throw new Error(`sig.json 的 sha256 与本地包不一致（远端 ${remote || '(空)'}）`);
    }
    if (String(sigResp.version || '') !== ver) {
      throw new Error(`sig.json 版本 ${sigResp.version || '(空)'} ≠ ${ver}`);
    }
    console.log(`      sig 校验一致（assets/${exeName}.sig.json ↔ 本地包 sha256）`);
  } catch (e) {
    if (e instanceof SyntaxError) {
      throw new Error(`assets/${exeName}.sig.json 不是合法 JSON —— 客户端会拒绝自动更新：${e.message}`);
    }
    throw e;
  }
  if (!skipUpload) {
    // 正常发版：线上必须等于**本次**刚签名的那一份。
    // 🔴 --setup 模式下线上 v.sha256/v.sig 是安装包（KunClient-Setup-<ver>.exe）的哈希；
    //    与主 exe 的签名不同，必须用 signedSetup（安装包）去比，不能拿主 exe 的签名比。
    const expectedSig = useSetup ? signedSetup : signed;
    const expectedSha = useSetup ? expectedSig.manifest.sha256 : signed.manifest.sha256;
    const expectedSg = useSetup ? expectedSig.manifest.sig : signed.manifest.sig;
    if (v.sha256) {
      // 线上响应真有校验数据时必须逐一对得上（有就不能放水）
      if (v.sha256 !== expectedSha || v.sig !== expectedSg) {
        throw new Error(`线上校验数据与本次签名不一致：sha256=${v.sha256} / sig=${String(v.sig).slice(0, 12)}…`);
      }
      console.log(`      校验数据 OK（sha256=${v.sha256.slice(0, 12)}…，sig 已下发）`);
    } else {
      // 公开 /api/app/version 不下发 sha256/sig：线上对了什么看不到。
      // 验收口径 = assets/<包>.sig.json 与本地产物逐字节一致（上一步已验过）。
      // 这与客户端自愈证据链（3.0.2 起从静态 sig.json 拉取验签数据）同一条路。
      console.log('      校验数据（公开响应不下发；assets/<包>.sig.json 已验收一致）');
    }
  } else {
    // 🔴 --skip-upload（只改库 / 只验收）时**不能**拿本地签名去比。
    //    `signPackageToDist()` 每次都按本地 exe 重新签一份，而线上那份是**上一轮**
    //    按当时上传的包签的。只要本地留的不是同一个文件（典型：本地是未加壳大包、
    //    线上是 `--packed` 传的 UPX 包），两者必然不等 —— 报
    //    「线上校验数据与本次签名不一致」，但线上数据其实完全正确。
    //    2026-11-03 发 2.2.0 就被这条误判了两次（线上 sha256 与线上 exe 完全匹配，
    //    已用客户端自己的 UpdateVerifier 验过 hashOk=1 sigOk=1）。
    //    这条分支只做自洽性展示，真正的「包与签名是否配对」由下面按体积核对兜底。
    // 🔴 公开 /api/app/version 不下发 sha256/sig（登录后才有，见 UpdateService），
    //    v.sha256 可能是 undefined —— 不能 slice 它，会假崩。上面的 sig.json 已验过。
    console.log(`      校验数据（--skip-upload：按线上现存的 sig.json 验收，不与本地重签比对）`);
    console.log(`        sha256=${v.sha256 ? v.sha256.slice(0, 12) + '…' : '(公开响应不下发；assets/<exe>.sig.json 已验收一致)'}`);
  }

  // 🔴 体积核对：sizeText 是服务端对 /assets 上那个文件 stat 出来的，等于「用户实际下载的体积」。
  //    这条断言就是防止「又传成 42MB 未加壳包」——本地发的是哪个包，线上就该是多大。
  //    ⚠️ --skip-upload 时**没有**本次上传，线上的包是上一轮传的，本地 exeBytes
  //       可能根本不是同一个文件（例如本地留着未加壳大包）。这条核对只在真上传时有效，
  //       否则会拿 27.4MB 去比线上 8.4MB 然后误报发版失败。
  if (v.sizeText && skipUpload) {
    console.log(`      线上体积 ${v.sizeText}（--skip-upload：未上传，按线上现值展示，不做本地比对）`);
  } else if (v.sizeText) {
    const localMb = exeBytes / 1024 / 1024;
    const got = parseFloat(String(v.sizeText));
    console.log(`      本地主包 ${exeBytes} B（${mb(exeBytes)}） → 线上 sizeText ${v.sizeText}`);
    if (Number.isFinite(got) && Math.abs(got - localMb) > 0.15) {
      throw new Error(`线上体积与本地包不一致：sizeText=${v.sizeText}，本地 ${localMb.toFixed(2)} MB` +
        `（可能又传成了未加壳大包，或 CF 缓存未过期）`);
    }
  } else {
    console.log('      ⚠️ 线上没有 sizeText（updateEnabled=false 或文件 stat 失败），无法自动核对体积');
  }

  if (v.downloadUrl) {
    const head = await new Promise((resolve) => {
      https.request(v.downloadUrl.startsWith('http') ? v.downloadUrl : LIVE + v.downloadUrl, { method: 'HEAD' }, (r) => resolve({ code: r.statusCode, len: r.headers['content-length'] })).on('error', () => resolve({ code: 0 })).end();
    });
    console.log(`      包直链 ${head.code}${head.len ? `（content-length ${head.len} B）` : ''}`);
    if (head.code !== 200) throw new Error('安装包直链不可用');
    // CF 缓存 /assets/*.exe 4h（见 MEMORY）—— 体积对不上多半是缓存还没过期，别误判成发版失败。
    if (head.len && Math.abs(Number(head.len) - exeBytes) > 1024) {
      console.log(`      ⚠️ 直链 content-length ${head.len} B ≠ 本地 ${exeBytes} B，可能是 CF 缓存（4h）还没过期，稍后复核`);
    }
  }
  conn.end();
  console.log('\n✅ 发版完成');
  // 🔴 必须显式退出：ssh2 的 conn.end() 不保证清掉内部 keepalive 定时器，
  //    进程会「活干完了但一直不退」（2026-10-21 两次都卡到超时才被杀）。
  process.exit(0);
})().catch((e) => { console.error('❌ 发版失败：', e.message); process.exit(1); });
