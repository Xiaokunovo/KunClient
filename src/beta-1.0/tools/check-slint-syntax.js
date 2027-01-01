// 只编译 Slint 文件（不编译 Rust），校验 .slint 语法与类型。
// 走 slint-compiler 的命令行入口：slint-viewer / slint-lsp 都行，
// 这里直接用 cargo 跑 slint-viewer --help 太重，改为检查 slint 语法的一个子集：
//   · 括号 / 花括号配平
//   · property 名与 Rust 侧 set_xxx 的对应关系（人工核对用）
// 真正的语法校验交给 cargo check -p kun-ui（在有完整工具链的机器上）。
const fs = require("fs");
const path = require("path");

const UI_DIR = path.join(__dirname, "..", "crates", "kun-ui", "ui");

let bad = 0;
function walk(dir) {
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) { walk(p); continue; }
    if (!e.name.endsWith(".slint")) continue;
    const text = fs.readFileSync(p, "utf8");
    // 去掉字符串与注释后再数括号，避免文案里的括号干扰。
    const stripped = text
      .replace(/\/\*[\s\S]*?\*\//g, "")
      .replace(/^\s*\/\/.*$/gm, "")
      .replace(/"(?:[^"\\]|\\.)*"/g, '""');
    const pairs = { "(": ")", "[": "]", "{": "}" };
    const stack = [];
    let line = 1;
    let ok = true;
    for (const ch of stripped) {
      if (ch === "\n") line++;
      if (pairs[ch]) stack.push([ch, line]);
      else if (ch === ")" || ch === "]" || ch === "}") {
        const top = stack.pop();
        if (!top || pairs[top[0]] !== ch) {
          console.log(`BAD  ${path.relative(UI_DIR, p)} 第 ${line} 行：括号不匹配 '${ch}'`);
          ok = false;
          bad++;
          break;
        }
      }
    }
    if (ok && stack.length) {
      const [c, l] = stack[stack.length - 1];
      console.log(`BAD  ${path.relative(UI_DIR, p)}：第 ${l} 行的 '${c}' 没有闭合`);
      bad++;
    } else if (ok) {
      console.log(`OK   ${path.relative(UI_DIR, p)}`);
    }
  }
}
walk(UI_DIR);
console.log(bad === 0 ? "\n所有 .slint 括号配平" : `\n${bad} 个文件括号不配平`);
process.exit(bad ? 1 : 0);
