# KunClient 1.0.6 发布说明

发布日期：2026-12-26

## 更新内容

### 新增「一键 ROOT」小窗
- 入口：主窗「快捷操作 → ROOT / ADB → 一键 ROOT」，点击后在主窗内弹出一个简单小巧的小窗（420×360，带遮罩，可点关闭）。
- 界面上只保留一个主按钮「一键 ROOT」、状态与结论区和关闭按钮，简单明了；不再提供整页的 Root / SU 工具页（`RootSuPage` 直接复用同一个小窗）。
- 后台真实执行，不伪造成功：
  1. 检测 ADB 设备：区分未发现设备、未授权 USB 调试、离线、处于 Fastboot 模式、ADB 工具不可用，并给出中文说明；
  2. 已有 root shell（`adb shell id` 已是 uid=0）直接成功并尝试 `adb remount`；
  3. 探测 Root 管理器（Magisk / Magisk Alpha / KernelSU / SukiSU Ultra / APatch / SuperSU / Superuser / KingRoot / KingoRoot / 360 超级 Root）；
  4. 尝试 `adb root`（处理 restarting / already root，重启 adbd 后轮询 `adb shell id` 直到 uid=0）；
  5. 尝试 `su -c id`（20 秒超时，等待手机上 SU 授权弹窗点「允许」）。
- 只有拿到 `uid=0` 才报成功；全部失败时输出诊断：设备摘要、当前 shell、adb root 原因、su 探测结果、Root 管理器、Bootloader 锁状态，以及按锁状态给出的下一步建议（解锁后修补 boot.img / init_boot.img，fastboot 刷入）。

### 手机投屏窗口更小巧简洁
- 独立投屏小窗由 430×500 收紧到 320×288：改用系统原生标题栏（窗口标题「KunClient · 手机投屏」），去掉自绘标题行、关闭按钮与日志面板。
- 控件改为紧凑胶囊：设备输入 + 刷新、模式（ADB 投屏 / OTG 鼠标 / 纯 OTG）、画质 原始/1080P/720P、帧率 60/30、码率 8M/4M/2M、音频/置顶复选、开始·停止投屏与截图。
- 日志面板改为底部两行状态区：状态圆点 + 状态文字，下面显示设备提示或失败原因（最多 3 行，自动换行）。
- 全部功能与命令不变（OTG 键鼠模拟、UHID 检测、截图等）；新增 `tests/mirror_dialog_contract.rs` 契约测试 3 项（小窗尺寸上限、主操作齐全、失败原因显示在底部状态区而非日志面板）。

### 包含 1.0.5 全部更新
- 修复「记住登录凭证」失效（已保存凭据自动回填，新用户保持空白）。
- 小巧简洁的单栏登录窗、云端驱动下载、直连/Cloudflare 自动择优与断点续传等（详见 `docs/release-1.0.5.md`）。

## 产物
- `dist-single/KunClient-1.0.6.exe`（21,718,039 字节，20.71 MB）
- SHA-256：`71b978b43f95d905864027a91611a35402fd31b472e4e92b3099d53fdafcaa72`
- 已生成并上传签名清单：`KunClient-1.0.6.exe.sig.json`、`update-manifest-beta.json`、`update-manifest.json`
- 线上已发布：`https://kunawa.cn/api/v2/app/version?channel=beta` 返回 `1.0.6`，`downloadUrl=/assets/KunClient-1.0.6.exe`，`updateManifestUrl=/assets/update-manifest-beta.json?v=1.0.6`；数据库备份 `database.sqlite.bak-2026-12-26-pre-1.0.6`。Stable / Legacy 仍为 1.0.5，未改动。

## 验证
- `cargo test -p kun-ui --offline`：全量通过（bin 单元测试 132 项通过 + 全部契约测试通过；其中 `menu_contract` 8 项、`root_dialog_contract` 3 项）。
- `root_dialog_contract` 守住：菜单「一键 ROOT」打开 `root-open` 小窗、小窗只有 1 个主按钮 + 1 个关闭按钮、`RootSuPage` 复用 `RootDialog`、后台线程执行并 `slint::invoke_from_event_loop` 回写状态/结论。
- `build-single-beta.ps1` 单文件构建与脱环境冒烟通过（`--version` 输出 1.0.6，GUI 启动 10 秒未崩，随包资源展开 19 个文件）。
- 解压核验产物：exe 内含「一键 ROOT」「一键 ROOT 失败：未发现 ADB 设备」等字符串。
- 线上 Beta 清单校验：sha256 一致 + 公钥验签 OK；`.sig.json` 一致；直链 HEAD 200，content-length 21,718,039。