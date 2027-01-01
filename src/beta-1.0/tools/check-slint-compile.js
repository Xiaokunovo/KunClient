// 用 slint 编译器实际编译 .slint，验证语法与属性名。
// 走 slint-compiler 的 Rust API：写一个最小 cargo 项目调用 slint_compiler::Compiler。
// 这样能拿到真正的编译诊断（属性名非法、类型不匹配都会报）。
const fs = require("fs");
const path = require("path");
const os = require("os");
const { execFileSync } = require("child_process");

const UI_DIR = path.join(__dirname, "..", "crates", "kun-ui", "ui");
const ROOT = path.join(__dirname, "..");
const CARGO = process.env.CARGO || "cargo";
const RUSTC_BOOTSTRAP = process.env.RUSTC_BOOTSTRAP || "1";

const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "kc-slint-"));
fs.writeFileSync(
  path.join(tmp, "Cargo.toml"),
  `[package]
name = "slint-probe"
version = "0.0.0"
edition = "2021"

[dependencies]
slint = { version = "1", default-features = false, features = ["std", "backend-winit", "renderer-femtovg", "compat-1-18"] }
slint-build = "1"

[build-dependencies]
slint-build = "1"

[[bin]]
name = "probe"
path = "src/main.rs"
`,
  "utf8"
);
fs.mkdirSync(path.join(tmp, "src"), { recursive: true });
fs.writeFileSync(
  path.join(tmp, "src", "main.rs"),
  `slint::include_modules!();

fn main() {
    // 逐个编译并实例化，检查每个组件的属性 setter 存在。
    let checks: Vec<(&str, fn(&slint::Weak<SettingsDialog>))> = vec![
        ("SettingsDialog", |d| { if let Some(d) = d.upgrade() { d.set_baud("921600".into()); d.set_status_text("x".into()); } }),
    ];
    for (name, f) in checks {
        let ctor: fn() -> Result<SettingsDialog, slint::PlatformError> = SettingsDialog::new;
        match ctor() {
            Ok(d) => { f(&d.as_weak()); println!("OK   {name}"); }
            Err(e) => { println!("BAD  {name}: {e}"); }
        }
    }
}
`,
  "utf8"
);
fs.writeFileSync(
  path.join(tmp, "build.rs"),
  `fn main() {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent".to_owned());
    config.compile("ui/main.slint").unwrap();
}
`,
  "utf8"
);
// slint 文件要能按 include 路径找到：把 ui 目录拷进 tmp/ui。
fs.cpSync(UI_DIR, path.join(tmp, "ui"), { recursive: true });

console.log("probing slint compile in", tmp);
try {
  const out = execFileSync(CARGO, ["run", "--quiet", "--target-dir", path.join(tmp, "target")], {
    cwd: tmp,
    encoding: "utf8",
    env: { ...process.env, RUSTC_BOOTSTRAP },
    stdio: "pipe",
  });
  console.log(out);
  console.log("SLINT_COMPILE_OK");
  try { fs.rmSync(tmp, { recursive: true, force: true }); } catch {}
  process.exit(0);
} catch (e) {
  const msg = (e.stderr || e.stdout || e.message).toString();
  console.log(msg.split(/\r?\n/).slice(-40).join("\n"));
  console.log("SLINT_COMPILE_FAILED");
  // 保留目录供排查。
  process.exit(1);
}
