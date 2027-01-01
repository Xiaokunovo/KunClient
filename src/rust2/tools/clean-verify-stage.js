// 清理 stage-verify-no-usb 造成的递归目录（脚本里 crates 是软链，
// 但把 STAGE 放在 ROOT 内部 → 软链指回自己，形成无限递归）。
// 这里用「不跟随 junction」的删除，避免爆栈。
const fs = require("fs");
const path = require("path");
const { execFileSync } = require("child_process");

const STAGE = "E:\\flashtool\\src\\rust2\\.verify-no-usb";

function rmrfNoFollow(p, depth = 0) {
  if (depth > 12) return;
  let st;
  try { st = fs.lstatSync(p); } catch { return; }
  if (st.isSymbolicLink()) {
    try { fs.unlinkSync(p); } catch {}
    return;
  }
  if (st.isDirectory()) {
    let entries = [];
    try { entries = fs.readdirSync(p); } catch {}
    for (const e of entries) rmrfNoFollow(path.join(p, e), depth + 1);
    try { fs.rmdirSync(p); } catch {}
    return;
  }
  try { fs.unlinkSync(p); } catch {}
}

rmrfNoFollow(STAGE);
console.log("exists after cleanup:", fs.existsSync(STAGE));
