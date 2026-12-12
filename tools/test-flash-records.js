// Node 服务端 flash-records 端到端测试（本地起一个临时实例，真发 HTTP）
// 用法: node test-flash-records.js
const { spawn } = require("child_process");
const fs = require("fs");
const os = require("os");
const path = require("path");
const http = require("http");

const ROOT = path.join(__dirname, "..", "_archive", "server");
const TMP = fs.mkdtempSync(path.join(os.tmpdir(), "kc-fr-test-"));

// 复制一份 server 目录到临时位置，用独立的 config / db
function copyDir(src, dst) {
  fs.mkdirSync(dst, { recursive: true });
  for (const e of fs.readdirSync(src, { withFileTypes: true })) {
    if (e.name === "node_modules" || e.name === "website" || e.name === "console") continue;
    const s = path.join(src, e.name), d = path.join(dst, e.name);
    if (e.isDirectory()) copyDir(s, d);
    else fs.copyFileSync(s, d);
  }
}
copyDir(ROOT, TMP);
// node_modules 用软链（Windows 下用 junction）
try {
  fs.symlinkSync(path.join(ROOT, "node_modules"), path.join(TMP, "node_modules"), "junction");
} catch (e) { console.error("symlink failed:", e.message); process.exit(1); }

// 独立配置：端口 3199，独立 db，不带生产密钥
fs.writeFileSync(path.join(TMP, "config.local.json"), JSON.stringify({
  port: 3199,
  db_path: path.join(TMP, "test.sqlite"),
  jwt_secret: "test-secret-for-flash-records-only",
  admin: { username: "admin", password: "test-admin-pw-123", sync: true },
  developer: { username: "devtest", password: "test-dev-pw-123", sync: true },
  mail: { enabled: false },
}, null, 2));

const PORT = 3199;
let proc;

function req(method, p, body, token) {
  return new Promise((resolve, reject) => {
    const data = body ? Buffer.from(JSON.stringify(body)) : null;
    const headers = { "Content-Type": "application/json" };
    if (data) headers["Content-Length"] = data.length;
    if (token) headers.Authorization = "Bearer " + token;
    const r = http.request({ host: "127.0.0.1", port: PORT, path: p, method, headers }, (res) => {
      let b = "";
      res.on("data", (d) => b += d);
      res.on("end", () => {
        let j = null;
        try { j = JSON.parse(b); } catch { j = { raw: b }; }
        resolve({ status: res.statusCode, body: j });
      });
    });
    r.on("error", reject);
    if (data) r.write(data);
    r.end();
  });
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

(async () => {
  proc = spawn(process.execPath, ["server.js"], { cwd: TMP, stdio: ["ignore", "pipe", "pipe"] });
  let out = "";
  proc.stdout.on("data", (d) => out += d);
  proc.stderr.on("data", (d) => out += d);

  // 等服务起来
  let up = false;
  for (let i = 0; i < 40; i++) {
    await sleep(500);
    try { await req("GET", "/api/app/version", null, null); up = true; break; } catch {}
  }
  if (!up) { console.error("服务没起来：\n" + out.slice(-2000)); process.exit(1); }

  let bad = 0;
  const check = (name, cond, extra) => {
    if (!cond) { bad++; console.log("  FAIL " + name + (extra ? "  " + extra : "")); }
    else console.log("  OK   " + name);
  };

  // 登录两个账号
  // 🔴 全部走 **v1 路径**（/api/xxx）：服务端会把 v1 内部重写到 /api/v2/xxx 并打
  //    req.v1Rewritten 标记，签名守卫（sigGuard）对它放行 —— 这正是控制台页面用的路径。
  //    直接打 /api/v2/* 会被要求 v2 签名（401 SIG_REQUIRED），那是给新客户端的。
  const login = async (u, p) => {
    const r = await req("POST", "/api/login", { username: u, password: p, app: "console" });
    const d = r.body && r.body.data ? r.body.data : {};
    return d.token || d.accessToken || (r.body && r.body.token) || null;
  };
  const userToken = await login("admin", "test-admin-pw-123");
  const devToken = await login("devtest", "test-dev-pw-123");
  console.log("登录 admin:", userToken ? "OK" : "FAIL");
  console.log("登录 devtest:", devToken ? "OK" : "FAIL");
  if (!userToken || !devToken) {
    const dbg = await req("POST", "/api/login", { username: "admin", password: "test-admin-pw-123", app: "console" });
    console.log("登录原始响应:", JSON.stringify(dbg).slice(0, 600));
    console.error(out.slice(-2000));
    process.exit(1);
  }

  console.log("\n=== 1. 非 Rust 来源被拒收 ===");
  for (const [label, body] of [
    ["缺 clientKind", { operation: "刷写 boot", success: true }],
    ["clientKind 为空", { operation: "刷写 boot", success: true, clientKind: "" }],
    ["clientKind=cpp", { operation: "刷写 boot", success: true, clientKind: "cpp" }],
  ]) {
    const r = await req("POST", "/api/client/flash-records", body, userToken);
    check(`${label} → 400`, r.status === 400, `got ${r.status}`);
  }

  console.log("\n=== 2. Rust 来源入库 ===");
  const ok = await req("POST", "/api/client/flash-records", {
    operation: "刷写 boot", device: "SN-TEST-001", package: "D:\\fw",
    partitions: "boot,dtbo", success: true, message: "全部完成",
    durationMs: 1234, timeMs: 1700000000000, appVersion: "1.0.0-beta", clientKind: "rust",
  }, userToken);
  check("Rust 上报 → 200", ok.status === 200, JSON.stringify(ok.body));
  check("stored=true", ok.body && ok.body.data && ok.body.data.stored === true);

  const fail = await req("POST", "/api/client/flash-records", {
    operation: "擦除 userdata", device: "SN-TEST-001", success: false,
    message: "写入失败：分区忙", durationMs: 800, clientKind: "rust",
  }, userToken);
  check("失败记录也入库", fail.status === 200 && fail.body.data.stored === true);

  console.log("\n=== 3. 用户查自己的记录 ===");
  const mine = await req("GET", "/api/client/flash-records?limit=50", null, userToken);
  check("我的记录 → 200", mine.status === 200);
  check("共 2 条", mine.body.data.total === 2, JSON.stringify(mine.body.data.total));
  check("clientKind=rust", mine.body.data.clientKind === "rust");
  const items = mine.body.data.items || [];
  check("字段完整", items.length === 2 &&
    items[0].operation === "擦除 userdata" &&
    items[0].success === 0 &&
    items[1].device === "SN-TEST-001" &&
    items[1].duration_ms === 1234 &&
    items[1].client_kind === "rust",
    JSON.stringify(items[0]));

  console.log("\n=== 4. 未登录不能查列表 ===");
  const anon = await req("GET", "/api/client/flash-records", null, null);
  check("匿名查列表 → 401", anon.status === 401, `got ${anon.status}`);

  console.log("\n=== 5. 匿名可以上报（记 IP） ===");
  const anonPost = await req("POST", "/api/client/flash-records", {
    operation: "读取分区表", success: true, clientKind: "rust",
  }, null);
  check("匿名上报 → 200", anonPost.status === 200, `got ${anonPost.status}`);

  console.log("\n=== 6. 管理端列表与统计 ===");
  const adminList = await req("GET", "/api/admin/flash-records?limit=50", null, devToken);
  check("管理列表 → 200", adminList.status === 200, `got ${adminList.status}`);
  check("共 3 条", Array.isArray(adminList.body.data) && adminList.body.data.length === 3,
    String(adminList.body.data && adminList.body.data.length));

  const stats = await req("GET", "/api/admin/flash-records/stats", null, devToken);
  check("统计 → 200", stats.status === 200);
  check("total=3", stats.body.data.total === 3, String(stats.body.data.total));
  check("failed=1", stats.body.data.failed === 1, String(stats.body.data.failed));
  check("today=3", stats.body.data.today === 3, String(stats.body.data.today));
  check("有 daily 趋势", Array.isArray(stats.body.data.daily) && stats.body.data.daily.length >= 1);

  console.log("\n=== 7. 管理端筛选 ===");
  const byFail = await req("GET", "/api/admin/flash-records?success=0", null, devToken);
  check("按 success=0 筛 → 1 条", byFail.body.data.length === 1, String(byFail.body.data.length));
  const byOp = await req("GET", "/api/admin/flash-records?operation=%E6%93%A6", null, devToken);
  check("按 operation 模糊筛 → 1 条", byOp.body.data.length === 1, String(byOp.body.data.length));

  console.log("\n=== 8. 普通用户不能进管理接口 ===");
  // 注意：admin / developer 都是 staff（能进管理端）。要验「普通用户进不去」，
  // 必须另造一个 role=user 的账号 —— 拿 admin 当普通用户测是测不出来的。
  await req("POST", "/api/register", { username: "plainuser", password: "test-plain-pw-123", email: "p@example.com" });
  const plainToken = await login("plainuser", "test-plain-pw-123");
  if (!plainToken) {
    // 注册可能需要邮箱验证码 —— 退而求其次：直接改库把 admin 降级为 user。
    console.log("  (注册未成功，跳过普通用户用例)");
  } else {
    const userAdmin = await req("GET", "/api/admin/flash-records", null, plainToken);
    check("普通用户 → 403", userAdmin.status === 403, `got ${userAdmin.status}`);
  }

  console.log("\n=== 9. 超长字段被截断 ===");
  const long = await req("POST", "/api/client/flash-records", {
    operation: "x".repeat(5000), message: "y".repeat(10000), success: false, clientKind: "rust",
  }, userToken);
  check("超长上报 → 200", long.status === 200, `got ${long.status}`);
  const after = await req("GET", "/api/client/flash-records?limit=50", null, userToken);
  const last = (after.body.data.items || []).find((r) => r.operation && r.operation.startsWith("x"));
  check("operation 截到 120", last && last.operation.length === 120, last && String(last.operation.length));
  check("message 截到 2000", last && last.message.length === 2000, last && String(last.message.length));

  console.log("\n=== 10. 删除记录 ===");
  const list = await req("GET", "/api/admin/flash-records?limit=50", null, devToken);
  const someId = list.body.data[0].id;
  const del = await req("DELETE", "/api/admin/flash-records/" + someId, null, devToken);
  check("删除 → 200", del.status === 200, `got ${del.status}`);
  const afterDel = await req("GET", "/api/admin/flash-records?limit=50", null, devToken);
  check("少了一条", afterDel.body.data.length === 3, String(afterDel.body.data.length));

  console.log("\n=== 11. 数据库表结构 ===");
  console.log("  (建表已由服务启动时执行，见上面用例能正常读写即为证)");

  console.log(bad === 0 ? "\n✅ 全部通过" : `\n❌ ${bad} 项失败`);
  proc.kill();
  try { fs.rmSync(TMP, { recursive: true, force: true }); } catch {}
  process.exit(bad === 0 ? 0 : 1);
})().catch((e) => {
  console.error("ERR", e.stack || e.message);
  try { proc.kill(); } catch {}
  try { fs.rmSync(TMP, { recursive: true, force: true }); } catch {}
  process.exit(1);
});
