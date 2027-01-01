# KunClient 1.0.13 发布说明

发布日期：2026-12-27
范围：手机投屏（scrcpy 小窗）易用化改造 —— 设备下拉点选、整行大主按钮、高级设置折叠、截图真正保存到电脑、无线调试 `adb connect`、关闭投屏窗口后状态自动复位。用户原始反馈：「投屏功能非常难用」。

## 改进

### 选设备：下拉点选，不用再手抄序列号
- 旧版设备输入框是 `TextField`（placeholder「留空自动选设备（或填 IP:5555）」），用户得自己去 `adb devices` 抄序列号，还得记住模式 / 画质 / 帧率 / 码率 / 音频 / 置顶 一堆平铺选项。
- 现在打开小窗自动扫描 ADB 设备，以「型号 · 序列号」写入下拉列表（`device-titles` / `device-serials`）；默认自动选中第一台，当前选中的设备仍在列表里就保持不动（多台设备点开下拉切换，当前设备右侧有矢量对勾）；一台设备时零操作，直接点「开始投屏」。
- 下拉框为空（未发现设备 / 未授权 / offline）时，点一下下拉框即重新扫描；右侧「刷新」按钮保留。未授权 / 不在可用状态的设备会给出具体到「请在手机上点『允许 USB 调试』」的提示，不再只显示一句「未发现 ADB 设备」。
- 下拉箭头与选中对勾用 Slint `Path` / `CheckGlyph` 矢量绘制，不依赖字体里的 `▾` / `✓` 字符（本机字体下这两个字符会显示成方框）。

### 主操作：一眼只有一个大按钮
- 新增 44px 高的整行主按钮 `BigAction`：未投屏显示「开始投屏」，投屏中变红描边「停止投屏」（配色与全局强调按钮一致，无实心红）。
- 次行只放「截图」+「高级设置 / 收起高级设置」两个次按钮。
- 小窗保持 320 宽、无日志面板、系统原生标题栏带 K logo；默认收起尺寸 **320×224**（比旧版 320×288 还矮 64px）。

### 高级设置：折叠起来，但一个选项都没少
- 模式（ADB 投屏 / OTG 鼠标 / 纯 OTG）、画质（原始 / 1080P / 720P + 帧率 60 / 30）、码率（8M / 4M / 2M）、音频 / 置顶复选、检测 UHID 全部收进「高级设置」折叠面板，默认收起；展开后窗口自动长高到 **320×396**（Slint `preferred-height: root.advanced-open ? 396px : 224px`，实测窗口随状态从 326×253 长到 326×425，含系统标题栏）。
- 传给 scrcpy 的真实参数完全没变：`--max-size` / `--video-bit-rate` / `--max-fps` / `--no-audio` / `--always-on-top` / `--keyboard=uhid --mouse=uhid` / `--otg --keyboard=aoa --mouse=aoa --no-audio`。
- 纯 OTG（无画面）下画质 / 帧率 / 码率 / 音频 / 无线连接整行禁用置灰。

### 截图：真的能拿到图
- 旧版「截图」只执行 `adb shell screencap -p /sdcard/kun_shot.png`：不带 `-s`（多设备会报错），图留在手机里，电脑上根本看不到。
- 现在走新命令 `mirror-shot [序列号]`（`tools::mirror_screenshot`）：`adb -s <序列号> shell screencap -p /sdcard/kunclient-shot.png` → `adb pull` 到电脑 `图片\KunClient\KunShot-年月日-时分秒.png` → 删除手机上的临时文件；拉回文件不足 100 字节视为失败并删除残件；成功后在状态区显示「截图已保存」+ 完整保存路径（目录优先 `用户目录\Pictures\KunClient`，没有图片目录时落到状态目录 `screenshots`）。小窗没有选设备时自动取第一台 ADB 设备。

### 无线调试：填 IP:端口 → 点「连接」
- 高级设置里新增「无线」一行：`TextField` 填手机「无线调试」页面显示的 IP:端口（placeholder「IP:端口（如 192.168.1.5:5555）」）+「连接」按钮。
- 点击执行 `adb connect <地址>`（10 秒超时）；adb connect 的退出码不可靠（失败也常是 0），新增纯函数 `parse_adb_connect_output` 按输出文本判定：含 `connected to` / `already connected to` 为成功，`failed to connect` / `cannot connect` / `unable to connect` 一律算失败并附排查提示（同一 Wi-Fi、已开无线调试、填对端口）。成功后自动刷新设备列表，无线设备进入下拉可选。

### 关掉投屏窗口后状态自动复位
- 旧版：用户直接点 scrcpy 窗口的 × 关闭投屏后，小窗按钮仍停在「停止投屏」，再点一次才回位。
- 现在：`scrcpy` 成功启动后，后台线程 `spawn_scrcpy_exit_watch` 等待子进程退出；带运行代数 `SCRCPY_RUN_GEN`（点「停止投屏」/重新启动都会 +1，旧进程的退出回调自动作废，不会覆盖新状态），代数一致且界面处于 mirroring 时通过 Slint 事件循环把按钮恢复为「开始投屏」、状态改为「投屏已结束」、第二行提示「投屏窗口已关闭，点『开始投屏』可重新打开」。
- 顺带修掉：打开小窗或投屏中刷新设备时，旧逻辑会把「投屏已启动」覆盖成「发现 N 台设备」；现在 `mirroring == true` 只更新下拉数据，不动状态行和失败原因。

### 状态区：失败原因说人话
- 状态第一行（状态点 + 文字）固定 16px，第二行（失败原因 / 命令输出 / 设备提示）占满剩余 64px 高区域、`max-lines: 3` 省略号收尾，不会把 224 高的小窗撑破。
- `run()` 把 adb 原始状态「adb 退出码 ExitStatus(..)」换成「xx完成」+ 命令输出放第二行；「投屏已启动」不再把 pid / 参数 / scrcpy 日志路径这些技术信息塞进第二行；刷新设备时清掉上一条失败原因。

## 改动文件
- `crates/kun-ui/ui/MirrorDialog.slint`（全量重写：`BigAction`、设备下拉浮层 + 透明遮罩、截图 / 高级设置次行、高级设置折叠面板、无线连接、矢量箭头 / 对勾、动态窗口高度 224↔396）
- `crates/kun-ui/src/main.rs`（`MIRROR_DIALOG_WEAK` / `SCRCPY_RUN_GEN`、`refresh_mirror_dialog_devices` 写设备下拉模型并自动选中、`adb connect` 分支、`mirror-shot` 分支、`spawn_scrcpy_exit_watch`、`mirroring` 时不覆盖状态、debug 预览 `KUN_UI_MIRROR_STATE=menu|adv|otg|mode2|error|mirror|shot`）
- `crates/kun-app/src/external_tools.rs`（`parse_adb_connect_output`、`screenshot_dir`、`mirror_screenshot` + 单测 `adb_connect_output_success_is_parsed_from_text_not_exit_code`）
- `crates/kun-ui/tests/mirror_dialog_contract.rs`（同步新尺寸 / 折叠契约 + 新增 `easy_mirror_flow_contract`）

## 验证
- `cargo check -p kun-ui --offline`：通过（0 error）。
- `cargo test -p kun-ui --offline`：**23 个测试套件 270 项通过、0 失败、3 ignored**（含 `mirror_dialog_contract` 5 项、`cleanup_log_scroll_contract` 4 项）。
- `cargo test -p kun-app --lib --offline adb_connect_output`：1 项通过。
- debug 预览截图验收（`tmp/shot-mirror.ps1`，320 宽小窗）：`idle` 326×253、`menu` 326×253（下拉两项 + 当前项对勾）、`adv` 326×425、`otg` 326×425（OTG 鼠标 + 检测 UHID）、`error` 326×253（3 行失败原因完整显示）、`mirror` 326×253（红色「停止投屏」）、`shot` 326×253（截图保存路径）。
- 未做真机联调：本机 `adb devices` 无设备，截图 / 无线连接 / 退出监听的真机路径依据单元测试与代码走查；界面上传参、命令分支均已验证进入对应 Rust 分支。

## 构建 / 发布
- 构建：`build-single-beta.ps1`（`cargo build --locked --release -p kun-ui` → strip → UPX → 追加 bundle → 隔离目录冒烟）；嵌入资源包 SHA-256 `6640b6bf129c364f628d3f35311a05d23e040421b2f3f9c16a90abf85c86e0c3`；strip + UPX 后 9,722,880 字节，追加 bundle 后 37,290,894 字节，尾部 `KCEMBED1` 正确。
- 脱环境冒烟（隔离 `KUN_STATE_ROOT`，不设 debug 预览）：`--version` 返回 `1.0.13`；GUI 启动 10 秒未崩溃；内嵌资源展开 63 个文件，`adb.exe`、`scrcpy.exe`、`magiskboot.exe`、`ksud.exe`、`kptools.exe` 以及 `magisk-alpha` / `kernelsu-next` / `sukisu`（含 android17-6.18 kg5/kg6 模块）均已落地。
- release 构建日志：`tmp/build-release-1.0.13.log`；发布日志：`tmp/release-1.0.13.log`。
- 产物：`deliverables/1.0.13/KunClient-1.0.13.exe`
  - 大小：37,290,894 字节（35.56 MiB）
  - SHA-256：`60365f69f487c1f81147ef44e4f9edd3a2071ba4aed96e7732353c7ad13e4b69`
  - 同目录保留 `KunClient-1.0.13-SHA256.txt`、`KunClient-1.0.13.exe.sig.json`、`update-manifest-beta.json`、`update-manifest.json`、`release-1.0.13.md`。
- Beta 发布：`node tmp/release-1.0.13.js` —— 只改 `beta_*` 设置与 `assets/update-manifest-beta.json` / `update-manifest.json`（备份 `database.sqlite.bak-2026-12-27-pre-1.0.13`）。
  - 线上验收：`channel=beta` → version=1.0.13、downloadUrl=`/assets/KunClient-1.0.13.exe`、changelog 9 行；`channel=stable` 与旧接口仍为 1.0.11 未动。
  - 线上 `update-manifest-beta.json` sha256 一致 + 公钥验签 OK；`KunClient-1.0.13.exe.sig.json` 一致；直链 HEAD 200、content-length=37290894；实际下载校验 SHA-256 与本地一致。