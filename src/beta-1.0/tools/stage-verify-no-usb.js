// 在**不修改任何 Cargo.toml** 的前提下，用 cargo 的 feature 覆盖把 kun-cli 的
// usb feature 关掉，从而在缺 gcc 的机器上编译 kun-ui 做语法/类型校验。
//
// 做法：生成一份临时 workspace 副本，把 kun-cli 的 kun-mtk 依赖 features 改成
// ["serial"]，其余源码原样（用软链避免拷 200MB）。
// 这只是**验证用的脚手架**，不会写回仓库。
const fs = require("fs");
const path = require("path");
const { execFileSync } = require("child_process");

const ROOT = "E:\\flashtool\\src\\rust2";
const STAGE = path.join(ROOT, ".verify-no-usb");

function rmrf(p) {
  if (!fs.existsSync(p)) return;
  const st = fs.lstatSync(p);
  if (st.isSymbolicLink() || st.isFile()) { fs.unlinkSync(p); return; }
  for (const e of fs.readdirSync(p)) rmrf(path.join(p, e));
  fs.rmdirSync(p);
}

rmrf(STAGE);
fs.mkdirSync(STAGE, { recursive: true });

// 软链每个顶层条目（crates / Cargo.toml / Cargo.lock / 其它），只把 crates 展开成真目录。
for (const e of fs.readdirSync(ROOT)) {
  const s = path.join(ROOT, e);
  const d = path.join(STAGE, e);
  if (e === "crates" || e === "target") continue;
  try { fs.symlinkSync(s, d, "junction"); } catch { fs.copyFileSync(s, d); }
}
fs.mkdirSync(path.join(STAGE, "crates"), { recursive: true });
for (const e of fs.readdirSync(path.join(ROOT, "crates"))) {
  const s = path.join(ROOT, "crates", e);
  const d = path.join(STAGE, "crates", e);
  try { fs.symlinkSync(s, d, "junction"); } catch { fs.copyFileSync(s, d); }
}

// kun-cli / kun-ui 是唯一需要真副本的（要改 Cargo.toml 与 main.rs 的路径依赖）。
for (const e of ["kun-cli", "kun-ui"]) {
  const s = path.join(ROOT, "crates", e);
  const d = path.join(STAGE, "crates", e);
  rmrf(d);
  fs.cpSync(s, d, { recursive: true, dereference: false });
}

// 关掉 usb feature。
const cliToml = path.join(STAGE, "crates", "kun-cli", "Cargo.toml");
let toml = fs.readFileSync(cliToml, "utf8");
toml = toml.replace(
  'kun-mtk = { path = "../kun-mtk", features = ["serial", "usb"] }',
  'kun-mtk = { path = "../kun-mtk", features = ["serial"] }'
);
fs.writeFileSync(cliToml, toml, "utf8");
console.log("staged:", STAGE);
console.log("usb feature disabled in staged kun-cli");
