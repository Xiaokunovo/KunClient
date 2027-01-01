# 发布历史（docs/releases）

每个版本一份文件：

- `<ver>.md` —— 完整发版说明（给官网/镜像/运维，含验收记录）。不是每个版本都有。
- `<ver>.update.txt` —— 客户端「发现新版本」弹窗里展示的文案，发版时喂给 `tools/release-client.js --changelog-file`。

`CHANGELOG.md` 仍是开发者向的完整流水账；这里是**面向发布**的纪要。

## 索引

| 版本 | 发版说明 | 更新弹窗文案 |
| --- | --- | --- |
| 2.0.3 | — | [2.0.3.update.txt](2.0.3.update.txt) |
| 2.0.4 | — | [2.0.4.update.txt](2.0.4.update.txt) |
| 2.0.5 | — | [2.0.5.update.txt](2.0.5.update.txt) |
| 2.0.6 | — | [2.0.6.update.txt](2.0.6.update.txt) |
| 2.0.7 | [2.0.7.md](2.0.7.md) | [2.0.7.update.txt](2.0.7.update.txt) |
| 2.0.8 | [2.0.8.md](2.0.8.md) | [2.0.8.update.txt](2.0.8.update.txt) |
| 2.1.0 | [2.1.0.md](2.1.0.md) | [2.1.0.update.txt](2.1.0.update.txt) |
| 2.1.1 | [2.1.1.md](2.1.1.md) | [2.1.1.update.txt](2.1.1.update.txt) |
| 2.1.2 | [2.1.2.md](2.1.2.md) | [2.1.2.update.txt](2.1.2.update.txt) |
| 2.1.3 | [2.1.3.md](2.1.3.md) | [2.1.3.update.txt](2.1.3.update.txt) |
| 2.1.4 | [2.1.4.md](2.1.4.md) | [2.1.4.update.txt](2.1.4.update.txt) |
| 2.2.0 | [2.2.0.md](2.2.0.md) | [2.2.0.update.txt](2.2.0.update.txt) |
| 2.3.0 | [2.3.0.md](2.3.0.md) | [2.3.0.update.txt](2.3.0.update.txt) |
| 2.3.1 | — | [2.3.1.update.txt](2.3.1.update.txt) |
| 2.3.2 | [2.3.2.md](2.3.2.md) | [2.3.2.update.txt](2.3.2.update.txt) |
| 2.3.3 | — | [2.3.3.update.txt](2.3.3.update.txt) |
| 2.3.4 | — | [2.3.4.update.txt](2.3.4.update.txt) |
| 2.3.5 | [2.3.5.md](2.3.5.md) | [2.3.5.update.txt](2.3.5.update.txt) |
| 2.3.6 | [2.3.6.md](2.3.6.md) | [2.3.6.update.txt](2.3.6.update.txt) |
| 2.3.7 | [2.3.7.md](2.3.7.md) | [2.3.7.update.txt](2.3.7.update.txt) |
| 2.4.0 | [2.4.0.md](2.4.0.md) | [2.4.0.update.txt](2.4.0.update.txt) |
| 3.0.0 | [3.0.0.md](3.0.0.md) | [3.0.0.update.txt](3.0.0.update.txt) |
| 3.0.1 | [3.0.1.md](3.0.1.md) | [3.0.1.update.txt](3.0.1.update.txt) |
| 3.0.2 | [3.0.2.md](3.0.2.md) | [3.0.2.update.txt](3.0.2.update.txt) |
| 3.0.3 | [3.0.3.md](3.0.3.md) | [3.0.3.update.txt](3.0.3.update.txt) |
| 3.1.0 | [3.1.0.md](3.1.0.md) | [3.1.0.update.txt](3.1.0.update.txt) |
| 3.1.1 | [3.1.1.md](3.1.1.md) | [3.1.1.update.txt](3.1.1.update.txt) |
| 3.1.2 | [3.1.2.md](3.1.2.md) | [3.1.2.update.txt](3.1.2.update.txt) |
| 3.1.3 | [3.1.3.md](3.1.3.md) | [3.1.3.update.txt](3.1.3.update.txt) |
| 3.1.4 | [3.1.4.md](3.1.4.md) | [3.1.4.update.txt](3.1.4.update.txt) |
| 3.1.5 | [3.1.5.md](3.1.5.md) | [3.1.5.update.txt](3.1.5.update.txt) |
| 3.1.6 | [3.1.6.md](3.1.6.md) | [3.1.6.update.txt](3.1.6.update.txt) |
| 3.1.7 | [3.1.7.md](3.1.7.md) | [3.1.7.update.txt](3.1.7.update.txt) |
| 3.1.8 | [3.1.8.md](3.1.8.md) | [3.1.8.update.txt](3.1.8.update.txt) |
| 1.0.0（Rust 正式版） | [1.0.0.md](1.0.0.md) | [1.0.0.update.txt](1.0.0.update.txt) |
| 1.0.11（Rust 正式版 · ROM 工具箱） | [1.0.11.md](1.0.11.md) | [1.0.11.update.txt](1.0.11.update.txt) |
| 1.0.14（Rust 正式版 · 改回系统标题栏 + MI 踢 EDL 修复） | [1.0.14.md](1.0.14.md) | — |
| 1.0.15（Rust 正式版 · 小米线刷勾选项：保数据 / 清除检测代码 / 回锁） | [1.0.15.md](1.0.15.md) | — |
| 1.0.19（Rust 正式版 · 工具小窗化 + 字库牌子 + 菜单整理 + 合规加固） | [1.0.19.md](1.0.19.md) | [1.0.19.update.txt](1.0.19.update.txt) |
| 1.0.20（Rust 正式版 · 更新弹窗下载中界面重做） | [1.0.20.md](1.0.20.md) | [1.0.20.update.txt](1.0.20.update.txt) |
| 1.0.21（Rust 正式版 · ADB 读取字库牌子 + 字库日志醒目显示 + FolkPatch / 超级密钥） | [1.0.21.md](1.0.21.md) | [1.0.21.update.txt](1.0.21.update.txt) |
| 1.0.22（Rust 正式版 · 辅助功能窗口化 + 命令行直开 cmd + 云端驱动一键安装 + 清理多余页面） | [1.0.22.md](1.0.22.md) | [1.0.22.update.txt](1.0.22.update.txt) |
| 1.0.26（Rust 正式版 · Vulkan 渲染 + 原生 TLS + 启动优化 + 云端工具包瘦身到 7.6 MB） | [1.0.26.md](1.0.26.md) | [1.0.26.update.txt](1.0.26.update.txt) |
| 1.0.9（Rust 正式版 · Beta 通道转正） | [1.0.9.md](1.0.9.md) | [1.0.9.update.txt](1.0.9.update.txt) |
| 1.0.0-beta-20261212（Rust 测试版） | [1.0.0-beta-20261212.md](1.0.0-beta-20261212.md) | [1.0.0-beta-20261212.update.txt](1.0.0-beta-20261212.update.txt) |
| 1.0.0-beta-20261128-r2（Rust 测试版，未上线） | [1.0.0-beta-20261128-r2.md](1.0.0-beta-20261128-r2.md) | [1.0.0-beta-20261128-r2.update.txt](1.0.0-beta-20261128-r2.update.txt) |
| 1.0.0-beta-20261129（Rust 测试版，未上线） | [1.0.0-beta-20261129.md](1.0.0-beta-20261129.md) | [1.0.0-beta-20261129.update.txt](1.0.0-beta-20261129.update.txt) |
| 1.0.0-beta-20261129-r2（Rust 测试版，未上线） | [1.0.0-beta-20261129-r2.md](1.0.0-beta-20261129-r2.md) | [1.0.0-beta-20261129-r2.update.txt](1.0.0-beta-20261129-r2.update.txt) |

## 命名约定

- 版本号三段式 `major.minor.patch`，见 [../release-process.md](../release-process.md)。
- 发版说明与更新文案必须同版本号，不允许跨版本复用或「先占号」。
- 旧版本文档允许状态标注（如「未真机验证」），不美化、不删风险声明。
- 2.4.0 曾经是被废弃的 2.3.1 草稿号，相关文件已随 2026-11-12 的整理删除。
