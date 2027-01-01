// kun-ui 的 Rust 源码语法自检（本机缺 gcc / bcryptprimitives，cargo check 跑不了，
// 这里用 rustc 的 `-Z parse-only` 等价手段做纯语法解析）。
// 做法：rustc --emit=metadata 会走到链接前的类型检查（太慢且要依赖），
// 改用「解析成 AST 后立刻报错」的方式：给 rustc 一个空 crate 作为入口，
// 把被检文件 include 进来 —— 类型错误会报，但**语法错误**会先报出来。
//
// 更实际的做法：直接用 `rustc --edition 2021 -Zparse-only` —— 但 -Z 需要 nightly。
// 所以这里用最朴素的办法：把文件塞进一个 mod 声明，交给 rustc 解析。
// 语法错误 → rustc 报 parse error；类型/依赖错误 → 忽略（我们只要语法）。
const { execFileSync } = require("child_process");
const fs = require("fs");
const os = require("os");
const path = require("path");

const TARGET = process.argv[2] || path.join(__dirname, "..", "crates", "kun-ui", "src", "main.rs");
const RUSTC = process.env.RUSTC || "rustc";

const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "kc-syntax-"));
const wrapper = path.join(tmp, "syntax_probe.rs");

// 用 #[path] 把目标文件作为模块引入，语法错误会在这里暴露。
fs.writeFileSync(
  wrapper,
  `#[path = ${JSON.stringify(TARGET)}]\nmod probe;\nfn main() {}\n`,
  "utf8"
);

let output = "";
let parseErrors = [];
try {
  execFileSync(RUSTC, ["--edition", "2021", "--crate-type", "bin", "--emit=metadata", "-o", path.join(tmp, "out.rmeta"), wrapper], {
    stdio: "pipe",
    env: { ...process.env, RUSTC_BOOTSTRAP: "1" },
  });
  output = "(compiled clean)";
} catch (e) {
  output = (e.stderr || e.stdout || e.message).toString();
}

// 只把「语法错误」算失败：类型错误（E0xxx 里非 parse error 的）说明语法是通的。
const lines = output.split(/\r?\n/);
parseErrors = lines.filter(
  (l) =>
    /error: (expected|unexpected|mismatched closing|unclosed|unterminated|this file contains|missing|unknown start)/i.test(l)
);
const otherErrors = lines.filter((l) => /^error(\[E\d+\])?:/i.test(l) && !parseErrors.includes(l));

console.log("=== 语法错误（必须为空）===");
console.log(parseErrors.length ? parseErrors.join("\n") : "(无)");
console.log("\n=== 其它错误（类型/依赖，本机环境导致，预期存在）===");
console.log(otherErrors.length ? otherErrors.slice(0, 12).join("\n") : "(无)");

try { fs.rmSync(tmp, { recursive: true, force: true }); } catch {}
process.exit(parseErrors.length ? 1 : 0);
