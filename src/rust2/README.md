# KunClient — Rust 全量重写工作区

> 方案与里程碑：[`../../docs/rust-rewrite-plan.md`](../../docs/rust-rewrite-plan.md)
> 原则：**不调用、不接入** 现有 C++/Qt/Node 产物；逐模块实打实重写，行为对齐 + 单测兜底。

## 目录

| Crate | 说明 | 依赖 |
|---|---|---|
| `kun-core` | 错误/类型/CRC32/字节序/XML 扫描器 | 零依赖 |
| `kun-storage` | GPT、LunCapacity、sparse / payload / rawprogram / dynamicsuper / OCDT / sysver / sampler / backup_resume | kun-core、serde_json、bzip2/lzma-rust2/zstd/sha2 |
| `kun-edl` | EDL 协议（Sahara + Firehose + OPPO VIP + 擦除哨兵）+ 传输 trait + 可选串口后端（`--features serial`） | kun-core、kun-storage、serde_json、serialport(可选) |
| `kun-mtk` | MediaTek BROM/DA 协议（13 个模块，100 项测试） | kun-core、serialport(可选) |
| `kun-app` | 编排层（EDL 主链路、config/crypto/net/ApiClient/Entitlement） | kun-edl、kun-storage、ureq、aes-gcm… |
| `kun-cli` | 无头 NDJSON CLI：`edl ping/ports/info/read-gpt/read-version/flash/reboot/reset` + 维护类 `storage-info/chip-info/read/sample/erase-part/format-disk/erase-lun/write-gpt/baseband-backup/oem-unlock/check-bcb/clear-bcb/factory-reset`（默认启用 serial） | kun-app、kun-storage |
| `kun-ui` | Slint 桌面壳（工作台 + 19 个页面；EDL 真机链路经 `kunclient-cli`） | slint |
| `kun-server` | 服务端（axum；lib+bin，/api/* 与 Node 契约对齐，12 项测试） | axum、rusqlite、lettre… |
| `kun-website` | 官网（axum SSR；首页/下载/changelog/法务，19 项测试绿） | axum |

## 构建与测试

> ⚠️ **Windows 上必须把 MSYS2 的 mingw64 放到 PATH 最前面**：`windows-result` 等 crate
> 走 `raw-dylib` 链接，需要 `dlltool.exe`。缺了它会报
> `failed to add native library ...kernel32.dll_imports.lib`（看起来像链接器坏了，
> 其实是找不到 dlltool）。`~/.cargo/bin` 里那份依赖库缺失，不能用。

```powershell
$env:PATH = 'E:\msys64\mingw64\bin;' + "$env:USERPROFILE\.cargo\bin;" + $env:PATH
cd src\rust2
cargo test --workspace        # 全量测试（472 项）
cargo build -p kun-cli --release   # 无头刷写 CLI（含 serial）
cargo build -p kun-ui --release    # Slint 桌面壳（需与 kunclient-cli.exe 同目录）
cargo build --release -p kun-server  # 服务端独立二进制
cargo run -p kun-app --example migrate_state   # 旧版用户数据迁移 + 校验
```

`kun-ui` 依赖 `kunclient-cli.exe`：EDL 真机链路（读写/擦除/维护动作）全部由 CLI 执行，
UI 只解析它的 NDJSON 事件并实时写操作日志。发布时必须两个 exe 放在同一目录。

布局预览（仅 debug 构建）：`$env:KUN_UI_PREVIEW='1'; cargo run -p kun-ui`
跳过登录直接进工作台，用来核对布局；**release 构建里整段被编译掉**，发布版仍强制登录。

## 工作台结构（2026-11-23 重做）

顶部四个下拉菜单，全部**不弹独立功能窗**：

| 菜单 | 内容 | 行为 |
|---|---|---|
| 快捷操作 | 重启到 FASTBOOT/FASTBOOTD/REC/EDL；全部工具（检测设备、全量信息、体检、命令行、投屏、日志、反馈） | 直接执行并把每一步写进操作日志 |
| 高通功能 | C++ 版「高级功能 ▾」那批：读分区表/版本/存储信息、字库牌子、读分区备份、采样校验、导出 GPT、恢复出厂、强开 OEM 解锁、基带备份、BCB 检查/清除、格式化/整盘清零、GPT 读写 | 后台跑 CLI，NDJSON 逐行进日志；危险项内联二次确认 |
| 辅助功能 | 设备管理器、ADB 指令、Fastboot 指令、EDL 串口枚举 | 点了直接开 cmd 窗口（`cmd /c start`），不另做界面 |
| 设置 | 设置 / 账号 / 关于 | 跳页面 |

左侧面板：串口 + 扫描端口 + 存储 + LUN → **资料目录（一行扁输入框，双击选择）** →
模式下拉（EDL / FASTBOOT / FASTBOOTD / REC / MTK / ADB 提权 SU）+ 查找分区 → 分区表 →
六个选项 → 四个操作按钮。

设计约束（改动前先读）：

- **没有「选择引导」复选框**：引导由资料目录自动发现（`.elf/.melf/.mbn`），
  目录里没有才用「选引导」手动指定。
- **资料目录是一行 24px 输入框**，不再是 40px 的大块。
- **模式项在资料目录下面**，不在顶部菜单里另开页面。
- 串口同一时刻只能有一个使用者：EDL 动作串行执行，重复提交会被明确拒绝。

## 云端功能全链路（2026-11-28）

> 配置与发布步骤见 [`CLOUD-SETUP.md`](CLOUD-SETUP.md)。所有云端能力均已从「库级实现」推进到**真实网络接线**，并通过本地 HTTP 端到端测试。

- ✅ 服务端新增 `GET /api/v2/app/update-manifest` + v1 别名：只下发离线签名清单的 4 个字段，`app/version` 同时下发 `updateManifestUrl` 与带票据的 `packageUrl`，下载接口原生支持 Range。
- ✅ 客户端 `HttpUpdateSource`：清单拉取（信封解包）→ 8 段 Range 并发下载（`UreqRangeFetcher` 支持自定义头）→ `safe_update_file_name` 防路径穿越/脚本注入。
- ✅ 修复真实缺陷：`download_and_verify` 原先重建清单时丢失 `sig`，真实验签必然失败；现在 `ReleaseInfo` 携带原始签名，`P256Verifier` 可验过 **sign-update.mjs 产出的 DER 签名**（新增互操作测试）。
- ✅ **端到端测试** `tests/update_http_e2e.rs`：内存 HTTP 服务器下发签名清单 + 支持 Range 的包，验证「清单 → 分段下载 → SHA-256 + ECDSA P-256 → 包落盘」；篡改包被删除且不安装。
- ✅ UI 接线：关于页/设置页「一键更新并安装」（后台线程），设置页「上传日志」「环境检测」「立即上报」，云端驱动页「固件目录」；`api firmware` 可直接查看服务端固件目录（失败回落内置官方入口）。
- ✅ 运行时资源云端下载：`platform-tools` / `scrcpy` 从服务端 meta + 分段下载 + SHA-256 校验 + 安全解压原子安装；投屏弹窗与云端驱动页均有按钮（见 `CLOUD-SETUP.md`）。
- ✅ 验签公钥通过 `KUN_UPDATE_PUBLIC_KEY_BASE64` / `KUN_UPDATE_PUBLIC_KEY_FILE` 注入；不配置则失败关闭。GitHub Actions 在 secret 配置后可自动签名，私钥不进仓库。
- ✅ 环境检测系统（2026-12-26，移植自 C++ `EnvReportService`）：进程名整名匹配（抓包 30 项 / 逆向 17 项）、系统代理注册表（仅抓包进程在跑时才判 `proxy_intercept`）、Root 证书 Subject/Issuer 特征词；匿名上报走 `challenge-anon` → puzzle → HMAC → `anonymous`。默认不检测不上报，仅设置页显式同意（`env_check_enabled`，或开发覆盖 `KUN_ENV_REPORT=1`）后启动 3 秒首检 + 每 10 分钟复检；环境干净/仅弱信号不发请求。

## 当前状态（2026-11-21，历史快照）

> 版本定位：**4.0.0（正式版桌面壳）**。2026-12-18 起界面换成 **KunGrid** 设计基座
> （冷石墨画布 + 单张大纸 + 深色终端块 + 56px 文字页签，详见 [`docs/kungrid.md`](docs/kungrid.md)），
> 与 3.2.0（Qt）的「白卡片 + 1px 描边」不是同一套视觉。设置页新增「接收 Beta 测试版更新」开关，
> 更新检查按 `channel=beta|stable` 分流。

- ✅ Sahara/Firehose/OPPO VIP/擦除哨兵 完整移植并通过 **内存假设备单测**（46 项）
- ✅ `kun-storage` 全部解析器（43 项测试）—— GPT/LunCapacity/sparse/payload/rawprogram/super/OCDT/sysver
- ✅ `kun-app`：配置/加密/ApiClient/Entitlement + 登录态、订阅服务与闸门、云端目录、8 段断点下载、诊断历史/统计/诊断包/刷前备份/成就/黄历/日志上报、更新包双层校验与安装脚本与总控编排、隐私安全的环境上报契约与最小环境采集、核心工具集与外围工具纯逻辑（**60 项 lib 测试 + 9 项集成测试**）
- ✅ `kun-cli edl flash --dry-run`：发现 → 解析 → 计划，真机路径已接线（serial 默认启用，11 项黑盒测试）
- ✅ 官网全部页面 + 资产 + 19 项测试
- ✅ MTK BROM/DA 全栈（100 项测试）；Slint UI 19 页面；顶栏版本、状态栏订阅读数/设备状态已接真实后端（kun-app 登录态 + 订阅权益），设备读数仍明确标注为本地预览
- ✅ 服务端 axum：12 项测试（health/登录/JWT/订阅 401/限流/体积上限/404）+ release 构建 + 独立进程 health 200
- ✅ M6 发布工程：GitHub Actions Rust 闸门（test + 三个 release 构建）；`THIRD_PARTY-NOTICES-RUST.md`（643 crate）；`tools/sign-update.mjs` 离线 ECDSA-P256 签名工具（缺私钥即失败关闭，已用临时密钥对验证验签通过）
- ✅ **真实外部工具调用（2026-11-21）**：`kun-app::external_tools` + `kunclient-cli tools adb-devices|adb-info|adb-reboot-edl|fastboot-devices|scrcpy`；已用连接的小新 Pad Plus（TB-J607F，root）实测通过（scrcpy 从版本子目录自动发现）。
- ✅ **真机 EDL 只读验证（2026-11-21）**：`edl ping --port COM3 --programmer prog_firehose_ddr.elf` 成功（`pong:true`，Sahara v2，UFS 123GB Micron MT128GASAO4U21）；`edl info` 二次握手因设备停留在 Firehose 状态超时（已知缺陷）；已发送 firehose reset 把设备恢复到 ADB 正常模式。未执行任何写/擦操作。
- ✅ **完整固件包 dry-run 预检（2026-11-21）**：TB-J607F 官方包（6×rawprogram / 6×patch / 28×img）解析通过，75 个刷写条目、6 个动态扇区延迟到设备端解析、5 个空 filename 擦除条目按安全口径跳过；未写设备。
- ✅ **真机刷写 bug 修复（2026-11-21）**：① `resolve_entry_sector` 在 LUN 容量已知时误把纯数字 `start_sector=6` 交给只认 `NUM_DISK_SECTORS` 的表达式解析器 → 改为纯数字直接返回；② `kun-edl::serial::write_all` 把整片（可达 8MiB）一次交给 Windows 串口驱动触发 `os error 87` → 改为 64KiB 分批写 + 每批排空。两处均已编译进 release CLI。
- ⚡ **刷写速率优化（2026-11-21，下一轮生效）**：定位到批间 `sleep(50ms)` 才是瓶颈（256KiB 在 921600 下仅需 ~2ms，96% 时间空睡）；改为 256KiB 块 + 去掉批间 sleep（靠驱动队列背压限速）+ 收尾排空 5ms 粒度。预计 1.2 → 3~5 MiB/s。当前正在运行的刷写用旧代码（进程占用 exe，无法热替换），不中断。
- ✅ **刷前 GPT 备份（2026-11-21）**：6 个 LUN 的 GPT 各 139KB 备份到 `dist/preflash-backup-20261121/`。
- ✅ **安装包适配（2026-11-21）**：用 C++ 版 `kc-installer-pack` 产出 `dist/KunClient-Setup-1.0.0-beta.exe`（11.31 MB，Rust UI 作为 `KunClient.exe` + platform-tools，自检通过）。

- ✅ **旧版用户数据迁移（2026-11-20）**：新增 `kun-app::migrate` 与 `cargo run -p kun-app --example migrate_state`；支持 settings.json / flash-history.jsonl / subscription.dat / `KC2.` DPAPI credentials.dat 的原样迁移与 Rust 解析器校验；本机实测 4 项格式校验全通过（含真实 DPAPI 解密），fdl-* 旧 C# blob 原样保留并诚实标注不可校验。
- ✅ **线上部署（2026-11-20）**：在 `206.187.215.152` 隔离编译 Linux 产物并切换 `kunawa.cn` 到 Rust 服务端（pm2 `KunClient-server-rust`，端口 3000），Node 进程保留停机可回滚，数据库备份 `database.sqlite.bak-rust-20261120121744`。
- ✅ **官网/控制台渲染修复并上线（2026-11-21）**：补齐 Rust 服务端缺失的 `Next.js` 静态路由（`/_next/*` immutable 长缓存）、法务页（`/terms` `/privacy` `/disclaimer`）、`/shots/*` 与 logo；补 v1 API 兼容——修复 v1 重写中间件「只改 URI 不改路由匹配」的缺陷，改为二次分发到 v2 路由（保留 `V1Rewritten` 让签名守卫放行），控制台 `/api/login` 等全部 v1 接口恢复；浏览器实测首页/控制台渲染正常、登录错误提示与按钮状态正确、全部路径 200。
- ℹ️ 官网截图为 `loading="lazy"`：滚动到「界面一览」区块时才加载，实测 5 张截图均能正常渲染（`naturalWidth=1280`），非故障。
- 🎨 **控制台登录页视觉打磨（2026-11-21）**：按官网 `kLightTokens` 同源设计重做登录页——柔和渐变背景、真实 logo、蓝色顶部色条、更醒目的标题/标签/输入框/主按钮、响应式窄屏布局。以追加覆盖 CSS 方式实现（不改 JS），原样备份 `console.css.bak-beautify` 可回滚。
- ✉️ **邮件规则调整（2026-11-21，已上线）**：① 发版群发改为**默认关闭、仅手动触发**——移除启动时的自动群发调用，管理员仍可通过 `/api/v2/admin/push-update` 主动推送（实测重启后 `last_notified_version` 未变、无群发日志）；② 登录通知改为**只在异地/新 IP 时发**——发邮件前查最近 90 天 `login_logs`，同 IP 已登录过则跳过（SQL 排除本次刚写入的记录，4 个登录入口统一生效）。
- ⬜ 线上写链路仍需在真实流量下持续观察（登录/验证码/下单/支付回调）；发布流水线自动化与签名私钥接入未做
- ✅ **EDL 真机回归（2026-11-28）**：TB-J607F（COM3 / 9008）跑通 19 项只读 + 破坏性用例，含整包 75 条目刷写 + fixgpt + 开机验证。发现的 5 项缺陷（大分区 `sens-read` 卡死 Firehose、跨 LUN 发现缺失 ×2、`chip-info --resume` 身份字段空白、Sahara 失败提示不可操作）**已全部修复并真机复验**，435 项测试全绿；详见 [`docs/real-hardware-regression-20261128.md`](../../docs/real-hardware-regression-20261128.md)
- ⬜ 剩余诚实缺口（2026-12-12 更新）：**MTK / VIP 真机回归**、`PostRebootWatch`（重启后判定设备是否真回来，依赖 USB 枚举）、快捷指令里的真实刷写链路上真机、ADB 读 GPT 的 root 路径、线上写链路（登录/支付）待真实流量观察。
  ~~`tools` 中依赖真实 adb/fastboot 执行的编排、EdlWorker 编排级流程、UI 各页面内部 mock 读数~~ —— **这三项已在 2026-12-12 收口**（新增 `kun-app::{adb_gpt, fastboot_fallback, flash_session, achievement_wall, host_os, shortcut_exec}`，清掉 UI 里 10 处假路径 / 假包名 / 假邮箱 / 假机型 / 假版本 / 假成就），详见 [`PORTING.md`](PORTING.md) 的「2026-12-12」章节。

## 2026-12-03：审计缺口收口（闸门 / 历史 / 预检 / 文件选择 / 发布包）

上一轮审计列出的「实现完整但没接线」全部补上，475 项测试全绿（原 462）。

| 缺口 | 之前 | 现在 |
|---|---|---|
| **订阅闸门** | `SubscriptionGate` 有实现、**全仓零调用点**，免费用户能用全部功能 | UI 11 处破坏性入口 + CLI `edl`/`mtk` 破坏性子命令全部过闸；登录同步快照、登出清理、启动读缓存预热；`LICENSE_REQUIRED` / exit 3 对齐 C++ headless |
| **刷机历史** | `diag::FlashHistory` 从不写盘，菜单「刷机记录」只跳内存日志 | 每次 EDL 动作结束自动落 `flash-history.jsonl`；日志页新增真实「刷机记录」卡片（刷新/导出 CSV/清空，清空需二次确认且自动先备份） |
| **`tools_extra`** | 整模块零调用方 | 固件三层预检接进「预检计划」与「写入分区」前（0 字节/关键镜像缺失/摘要不符直接拦下）；快捷指令接进 UI（`shortcut list/run/save`，失败即中止） |
| **假文件选择器** | `FilePickerDialog` 列出写死的假路径（`D:\roms\aurora_3.0.9_ota\...`） | 换成 Windows 原生对话框（`sys pick-file` / `sys pick-dir`）；5 个页面的假默认路径全部清空 |
| **发布包缺静态资源** | 手工打的 zip 只有 exe+DLL+`assets/`，`/console/` `/admin/` 404 | 新增 `tools/package-release.ps1`：自动收集 console/admin/website/assets + PE 导入表递归解析 DLL 依赖 + 11 项自检（缺文件直接 fail），已接进 CI |

新增 CLI 能力：`history list|export|clear|append`（`clear` 必须 `--yes`）。

验证：`cargo test --workspace` **475 passed / 0 failed / 1 ignored**；发布包用最小 PATH 实测 `kun-ui.exe` 弹窗、`kun-server.exe` 的 `/console/` `/console/console.css` `/console/console.js` `/admin/` `/` 全部 200。

> ⚠️ 仍待真机：MTK / VIP 回归、快捷指令里的真实刷写链路（当前逐步落到已实现的 CLI 动作上，但未上真机）。

> 历史 Rust 栈（`../rust/`）已冻结存档，本工作区不引用、不继承它的任何代码。
