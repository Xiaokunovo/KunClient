// `kun_cli` 库入口：与独立 `kunclient-cli` 共用同一份实现。
//
// 以前 Cargo.toml 把 lib 和 bin 的 path 都指到 main.rs，Cargo 会发出
// multiple build targets 警告；PowerShell 严格构建脚本会把这条 stderr 当失败。
// include! 让 lib crate 根直接展开 main.rs（同一 crate 根，`crate::` 路径一致），
// 既保留单份实现，又让 Cargo 两个 target 各有独立路径。

include!("main.rs");
