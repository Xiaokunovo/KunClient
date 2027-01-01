// 编译 .slint 文件为 Rust 模块（slint-build）。
// 注意：必须监视整个 ui/ 目录（递归），否则改 pages/ widgets/ theme/ 下的文件不会触发重编。
fn main() {
    println!("cargo:rerun-if-changed=ui");
    // build-single-beta.ps1 在打包时设置；只影响官方构建的证书摘要，不读取私钥。
    println!("cargo:rerun-if-env-changed=KUN_EMBED_BUNDLE_SHA256");
    slint_build::compile("ui/main.slint").expect("编译 ui/main.slint 失败");

    // Windows 任务栏 / 资源管理器用的 exe 图标：把品牌 K logo 的 .ico
    // 通过 windres 编成 COFF 资源对象并链进最终 exe（Slint 的窗口图标只管窗口左上角）。
    #[cfg(windows)]
    {
        use std::path::Path;
        use std::process::Command;

        println!("cargo:rerun-if-changed=resources");
        let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR");
        let obj = Path::new(&out_dir).join("app-icon.o");
        let rc = Path::new("resources/app.rc");

        let run = |program: &str| -> bool {
            Command::new(program)
                .args(["-O", "coff", rc.to_str().unwrap(), "-o", obj.to_str().unwrap()])
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        };

        // 构建机上 MSYS2 mingw64 在 PATH 最前面（见 README）；找不到时再试常见安装路径。
        if !run("windres") && !run("E:/msys64/mingw64/bin/windres.exe") {
            panic!("windres 不可用，无法把品牌 logo 嵌入 exe；请把 MSYS2 mingw64/bin 加入 PATH");
        }
        println!("cargo:rustc-link-arg={}", obj.display());
    }
}
