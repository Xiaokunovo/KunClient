# KunClient 1.0.7 发布说明

发布日期：2026-12-26

## 更新内容

### 修复手机投屏小窗标题栏左上角不显示 logo
- 1.0.6 把投屏小窗改成系统原生标题栏后，`MirrorDialog` 没有设窗口图标（主窗 / 登录窗都设了 `assets/logo.png`），左上角显示为系统默认的空白程序图标。
- 现在 `MirrorDialog.slint` 的 `Window` 增加 `icon: @image-url("assets/logo.png");`，原生标题栏左上角显示 KunClient 的 K 图标，与主窗、登录窗一致。
- `tests/mirror_dialog_contract.rs` 新增 `mirror_dialog_sets_titlebar_logo`：守住投屏小窗和主窗 / 登录窗都设置同一个 logo 图标。

### 修复部分设备打开窗口位置不居中
- 根因：旧居中逻辑把 `GetSystemMetrics` 的**物理像素**直接当 Slint `LogicalPosition` 传给窗口，Slint 又按系统缩放乘了一遍——在 125% / 150% / 200% 缩放的电脑上窗口整体偏右下（150% 的 1080p 上登录窗偏右 500 多像素、下缘还跑出屏幕）；登录窗尺寸还写死成旧值 320×400（实际 372×372）；只认主屏、不扣任务栏；投屏 / VIP 授权 / FDL 签名三个独立弹窗从没设过位置，弹到哪里看系统默认。
- 现在统一走 `center_window_before_show`（`main.rs`）：按**目标显示器工作区 `rcWork`（扣掉任务栏）的物理像素**居中，用 `PhysicalPosition` 交给 Slint（不再做逻辑/物理换算）；DPI 按窗口所在那块屏取（`GetDpiForWindow` / `GetDpiForMonitor`），多屏 / 混合缩放也对得上；弹窗跟随主窗所在显示器；首次显示按 `AdjustWindowRectExForDpi` 估算外框，窗口建好后 50ms 再按 `GetWindowRect` 实测外框校准一次。
- 覆盖全部独立窗口：登录窗（372×372）、主窗（920×590 no-frame）、手机投屏（320×288）、设备授权（780×560）、FDL 签名（620×360）；窗口比工作区还大时贴工作区左上角，不产生负坐标。
- 新增 `window_center_tests` 单元测试 7 项：1080p 居中、150% 缩放（1380×885 物理框居中）、扣任务栏工作区、副屏偏移、超屏夹取、带标题栏外框估算随 DPI 放大、契约守卫（禁止再用 GetSystemMetrics 逻辑坐标）。

### 包含 1.0.6 全部更新
- 一键 ROOT 小窗、小巧简洁的手机投屏窗口（320×288）等（详见 `docs/release-1.0.6.md`）。
- 同时打包了 1.0.6 之后共享工作区内的其他已合入改动（更新说明弹窗可滚动等）。

## 产物
- `dist-single/KunClient-1.0.7.exe`（21,718,551 字节，20.71 MB）
- SHA-256：`5a1c6270ab06b4375aee352b40571e7f9ed4404957c676503693e183861e7a92`
- 已生成并上传签名清单：`KunClient-1.0.7.exe.sig.json`、`update-manifest-beta.json`、`update-manifest.json`
- 线上已发布：`https://kunawa.cn/api/v2/app/version?channel=beta` 返回 `1.0.7`，`downloadUrl=/assets/KunClient-1.0.7.exe`，`updateManifestUrl=/assets/update-manifest-beta.json?v=1.0.7`；数据库备份 `database.sqlite.bak-2026-12-26-pre-1.0.7`。Stable / Legacy 仍为 1.0.5，未改动。

## 验证
- `MirrorDialog.slint` 加 `icon:` 后重新构建 debug，`KUN_UI_PREVIEW=1 KUN_UI_MIRROR=1` 截图核对：原生标题栏左上角显示 K 图标（`tmp/mirror-logo-idle.png`、`tmp/mirror-logo-titlebar-zoom.png`）。
- `cargo test -p kun-ui --offline --test mirror_dialog_contract`：4 项通过（原 3 项 + 新增 logo 图标 1 项）。
- `build-single-beta.ps1` 单文件构建与脱环境冒烟通过（`--version` 输出 1.0.7，CLI/busybox 模式 ✓，GUI 启动 10 秒未崩，随包工具展开 19 个文件）。
- 线上 Beta 清单校验：sha256 一致 + 公钥验签 OK；`.sig.json` 一致，version=1.0.7；直链 HEAD 200，content-length 21,718,551。
- 窗口居中实测（工作区 1920×1032，`tmp/winpos.ps1` 读窗口实际坐标）：
  - 100%：主窗 (500,221) 920×590、登录窗 (771,315) 378×401、投屏小窗 (792,352) 336×327，均为工作区正中；
  - 模拟 150%（`SLINT_SCALE_FACTOR=1.5`）：主窗 (270,73) 1380×885、登录窗 (678,222) 564×587、投屏小窗 (712,280) 496×471（修复前登录窗在 (1200,510) 偏右 522px 且下缘出屏）；125% / 200% 同样居中（200% 超出屏高时贴顶不产生负坐标）；
  - 发布产物 `dist-single/KunClient-1.0.7.exe` 复测：登录窗 100% → (771,315)、150% → (678,222)。
- `cargo test -p kun-ui --bin kun-ui window_center_tests`：7 项全部通过。