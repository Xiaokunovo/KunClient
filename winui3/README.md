# KunClient WinUI 3（C# / .NET）—— 整个 UI 层重写

> 目标：把现有 C++/Qt6 UI 全面替换为 **C# / .NET 10 + WinUI 3**（Windows App SDK）。
> 状态：**批次 10 完成（全部 Qt 页面真实化）** —— 登录/订阅全在 WinUI 3 进程内原生 C#；`dist-winui3\` 交付物自检 22/22；
> EDL 真机（Lenovo TB-J607F，9008）只读 + 备份 + 写回读闭环跑通；单文件自包含版在 Win11 26300 更新后启动失败（§7）。

## 0. 本次实跑结论（2026-11-14）

- 技术栈：**C# / .NET 10 + WindowsAppSDK 2.6.5**（本机无 MSVC → C++/WinRT 无法编译，用户确认改走 C#）；
- 运行时：dev 机已装 WindowsAppRuntime **2.6.5** 四件套（Fwk / Main.2 / Singleton / DDLM — 之前缺 DDLM，已用官方安装包补齐）；
- 自检（KC_WINUI_SELFTEST=1）启动 → 展示 → 干净退出，**exit 0**（DeviceHome / EdlFlash 均通过）；
- 批次 1 已落地：**EDL 页完整闭环**——真实串口枚举（System.IO.Ports）+ mock 连接/读分区表/勾选/写入/擦除/一键刷机 + 手绘进度条 + 操作日志 + 自绘分区表；
- 🔴 **本机运行时的系统性控件故障**：`NavigationView` / `ListView` / `ProgressBar` 初始化必崩（combase.dll / Microsoft.UI.Xaml AV）。
  所有页面必须手搓替代：侧栏（MainWindow）、分区表（自绘 Grid）、进度条（手绘 Border 轨道）；SDK 修复后可回切。
- 引擎桥（C++ → C# P/Invoke）：KunClientEngine（SHA-256 / GPT / Sahara / Firehose 帧）+ KunClientBridge（Qt 登录/订阅全链）均已接入；真机协议闭环待实测。（批次 6 更新）

## 1. 为什么不是还沿用 Qt
用户决策（2026-11）：整个 UI 层重写。原因：Qt 工具链在本机（MSYS2 mingw）长期割裂、
Windows 生态原生控件/高 DPI/无障碍体验、以及外壳统一性。

## 2. 架构（目标态）

```
┌─────────────────────────── KunClient.App（WinUI 3）───────────────────────────┐
│  MainWindow（外壳）：顶栏（品牌/状态/主题/⌘K）+ NavigationView 侧栏          │
│  Views/（逐页迁入）                                                         │
│  Styles/Theme.xaml（从 redesign-2026-11.md 第二轮令牌表移植）               │
│  Engine/  ──（桥）──► P/Invoke → 现有 C++ 核心（EdlWorker / Firehose /      │
│                     订阅服务 / ApiClient …）编成独立 native 库（下一批次）   │
└──────────────────────────────────────────────────────────────────────────────┘
业务层 不变：协议 / 存储 / 认证 / 订阅 这些 C++ 引擎继续走，只换皮 UI。
```

## 3. 页面迁移清单（对照 Qt 版 20 页）

| Qt 页面 | WinUI 3 | 批次 |
|---|---|---|
| DeviceHome（概览） | OverviewPage（已做试点） | 0 |
| Qualcomm EDL | EdlPage | 1 |
| FASTBOOT | FastbootPage | 1 |
| 欧加线刷 / 小米线刷 / 可视刷写 / Payload | OnePlus/Xiaomi/Visual/Payload | 1 |
| MTK / 批量刷机 | MtkPage / BatchPage | 2 |
| 安卓工具 / 一键Root / 固件下载 | AndroidTools / Root / Download | 2 |
| 投屏 / 应用管理 / 文件传输 | ScreenMirror / AppManager / FileTransfer | 3 |
| 命令行 / 快捷指令 / 云端驱动 | Console / Shortcuts / CloudDriver | 3 |
| 设置 / 关于 | Settings / About | 3 |
| 订阅窗 / 检查更新 / 登录 | Subscription / Update / Login（C# 原生拆出） | 3 |

## 4. 落地批次

- **批次 0（本次）**：工程骨架可编译可运行；外壳（导航/顶栏/命令面板）、概览试点、
  命令面板 Ctrl+K、深浅主题 Ctrl+T 切换、占位页面体系、本 README。
- **批次 1（本次完成）**：EDL 页面完整闭环（串口枚举 → 连接 → 读分区表 → 勾选 → 写入 → 日志 → 进度 + 擦除/一键刷机 mock）；
  自绘分区表与进度条绕过运行时故障组件；**C++ 桥尚未接入，协议层仍待 Firehose/Sahara**。
  桥前 UI 使用模拟进度（不连真机也能跑通）。
- **批次 2（本次完成前半）**：新增 FASTBOOT / 设置 / 关于；其余 11 页（MTK / 批量刷机 / 工具页群）全部补齐并通过无头自检（20/20 页 EXIT=0）；
  **C++ 引擎桥真跑通了**（SHA-256 原生双实现一致）；登录/订阅窗本地化、真机联调仍欠。
- **批次 3**：引擎桥真解析 GPT（`kc_engine_gpt_parse`）——三分区探针验证（非 mock）。
- **批次 4**：Sahara 协议编解码迁入引擎（`kc_sahara_build / parse / hello_response`），hello_rsp 逐字一致。
- **批次 5**：UpdateService 核心（`kc_engine_range_plan` / `kc_engine_crc32` / `kc_firehose_build_configure / parse_response`）+ 登录/订阅页本地化。
- **批次 6**：**KunClientBridge.dll**（静态 Qt6，C ABI）：登录/订阅/下单/兑换/试用全部**进程内**调用，不重写 Qt 加密栈；
  `CliBridge` 废弃子进程路径；22 页自检全 EXIT=0；实机 probe 读到缓存登录态（小坤ovo / developer / 高级会员 / licensed=true）。
- **批次 7（B 完成）**：把 Qt 加密栈**等价移植成 C#**——`Engine/QtCrypto.cs`（SHA-256/HMAC/HKDF/AES-GCM）
  + `Engine/ApiClient.cs`（握手 + X-Sig-* 签名 + A256GCM 信封）+ `Engine/Entitlement.cs`（权益值类型 + 72h 宽限 + 时钟回拨保护）
  + `Engine/AuthSession.cs` / `Engine/SubscriptionService.cs`（login.dat / subscription.dat，KC1. 格式与 Qt 双向兼容）。
  验证：CNG 探针对照 5 组向量逐字节一致；**kunawa.cn 生产 round-trip**（handshake → 签名 GET /subscription/me → 体解密 → 权益刷新，
  daysLeft 2912155→2912154、serverTime 更新）；22 页自检全 EXIT=0；**不再依赖 KunClientBridge.dll**（csproj 去掉部署项，README §5/§7 同步）。
- **A（真机联调）—— Lenovo TB-J607F 小新 Pad Plus（SM6150 平台，ZUI R，9008 EDL / COM3，2026-11-15 实测通过）**：
  - `connect`（Sahara 握手 → programmer `prog_firehose_ddr.elf` 上传 → Firehose configure；8 MiB payload 被设备 NAK → 自动降档 1024 KiB → 成功）；
  - `getstorageinfo`（MICRON `MT128GASAO4U21`，123.4 GB，6 LUN）；6 个 LUN 的 **GPT 全部读出，86 个分区**（属性/LBA/类型全部解析）；
  - `readVersionInfo`（从 super 动态分区元数据识别 `brand=XIAOMI`、`productName=Lenovo TB-J607F`、`model=SM6150`）；
  - `backup` **6 个关键分区**（persist 32 MB / oemowninfo 1 MB / boot_a ~96 MB / vbmeta_a / vbmeta_system_a 64 KB / dtbo_a 24 MB）全部落盘成功；
    并与 QPST 原厂包对照：`oemowninfo` 一致、`persist`/`boot_a`/`dtbo_a`/`vbmeta_a` 等均不同——设备跑的不是原厂包，**未盲刷**；
  - **写闭环**：把备份的 `boot_a` 原样写回（同一镜像），回读 `MD5` 逐字节一致（`78117C15...F730D48`），分片 1024 KiB × 96 片，**10.6 MiB/s**；
  - 修复了真实 bug（`cef494b`）：qcusbser 在 Windows 上 **TX 按配置波特率渗流**（115200→1 MiB 块 ≈ 92s，顶穿 drain 超时，一切写块均走不出来、boot_a 字节级原样无损）；
    波特率提到 **921600**（ACK 正常、GPT 3.4 MiB/s 直通）并把 raw 数据块的 `writeAll` 超时改成按块长伸缩；
  - 设备侧 boot_a 维持原备份内容，`persist`/`oemowninfo` 未被触碰。当前设备仍在 EDL 9008 模式（需手动重插或 `adb reboot edl` 后正常开机）。
  - 遗留：**未做全量刷机**（4.4 GB QPST 包会覆盖 persist 校准数据 + 当前 build → 未经你明确授权不执行）；
    错误诊断：connect 失败信息现在能精确到 Sahara/预读/解压/握手阶段。Qt CLI 入口：stdin NDJSON（`--cli`，`KC_SKIP_LICENSE=1`）。
- **批次 8**：自包含**单文件**发布（`Properties/PublishProfiles/SelfContained.pubxml`：
  `PublishSingleFile` + `WindowsAppSDKSelfContained` + `EnableMsixTooling` + 引擎 DLL 自解包），产物单个 `KunClient.exe`（~227MB，零安装依赖）；
  实测 About/Login/Subscription/EdlFlash/FastbootFlash 自检 ExitCode=0（`KC_WINUI_SELFTEST=1 ... Start-Process -Wait`）。
  订阅 6h 定时后台刷新补齐（非 UI 线程，防重入）。
- **批次 9**：全部 Qt 页面迁入 WinUI 3（mock 骨架 → adb/fastboot/本地解压实跑）：AndroidTools（TWRP 读写/擦/ZIP 刷入 + Payload→Fastboot + MD5/SHA256）、
  Fastboot 页重写（getvar all/partition-size + rom 目录自动匹配 + 真 fastboot flash/erase/vbmeta）、MtkFlash（scatter 解析 + fastboot 刷入）、
  BatchFlash（多设备多镜像顺序刷入）、AppManager/FileTransfer/CommandConsole/Shortcuts/ScreenMirror/CloudDriver/Y700 两页全部实跑；
  11 页新建 4 行空 XAML（修 Frame.Navigate 0xC0000005），`ToolShell` 线程安全（SynchronizationContext 投回 UI 线程）。
  22 页自检全 EXIT=0。
- **批次 10（本次，全部移植完）**：最后 4 页 + 引擎补齐：
  - 新引擎：`PayloadParser.cs`（CrAU manifest 解析 + REPLACE/ZERO/DISCARD 全提取；REPLACE_BZ/XZ/ZSTD 走 Windows 自带 `tar.exe`(bsdtar) 解压；增量包报错说明）、
    `GptParser.cs` / `GptAdb.cs`（纯 C# GPT 512/4096 双扇区；dd + root + pull）。
  - **PayloadPage**：ota `payload.bin` 解析 → 分区列表 → 提取选中/全部（`Extract()` 真写 extents）。
  - **OnePlusFlashPage**：`.ofp/.ops` → `adb edl <file>`；`.ozip/.zip` → tar 解压 → payload.bin 解析提取 → fastboot 逐个 flash / flash_all.bat / rawprogram*.xml 对照刷写。
  - **XiaomiFastbootPage**：选 ROM 目录或 .tgz（tar 解压）→ 解析 `flash_all*.bat` 得分区清单 → 三种模式（全盘/保留数据/上锁）执行。
  - **VisualFlashPage**：adb root 读磁盘头 → 纯 C# GPT 可视化（512/4096）+ 备份/恢复 GPT + rawprogram0.xml 导出 + 选中分区导出/刷入。
  - 引擎单测：合成 CrAU payload 的 `IsCrAu/Inspect/Extract` 全通过；合成 GPT（512/4096 双扇区）sniff+解析正确；22 页自检全 EXIT=0（debug + 4 键）。
  - 未做（与 Qt 口径一致，未伪装完成）：**EDL 页运行时链路在 WinUI 3 尚未接真机**（批次 A 用 Qt `--cli` 完成；本次未动 COM3）；
    MTK BROM DA 协议、OnePlus OPS/OCDT 私有格式、CloudDriver 内部签名校验，三项都展示为「未实现/需登录」，未标成功能已完成。

## 5. 引擎桥（C++ → C#）现状 / 下一步

**KunClientEngine.dll**（无 Qt 依赖，纯 C ABI，入库可构建）——已跑通四条真链路（非 mock，探针逐字节验证）：
1. SHA-256（原生 == .NET；`8318c0bc…`）；
2. GPT 解析（三分区探针 → rc=3，LBA 34-40 / 41-48 / 49-60）；
3. Sahara 协议编解码（hello_rsp 逐字一致，build/parse 往返 0x0d 匹配）；
4. UpdateService 核心（`kc_engine_range_plan`：2 MB→4 段、8 MB→上限 8 段、覆盖 100%；`kc_engine_crc32`：IEEE 检查值 0xCBF43926 一致；
   `kc_firehose_build_configure` / `kc_firehose_parse_response`：真 XML 帧编解码，ACK/NAK 探针校验）。
   接入：EDL 页「加载模拟 GPT」、EDL 连接字节入日志、About「验证引擎桥」、`Engine/NativeMethods` + `Engine/EngineBridge` 三层绑定范式
   （`RangePlan` / `Crc32` / `BuildFirehoseConfigure` / `ParseFirehoseAck` 均已封装）。

**KunClientBridge.dll**（静态 Qt6，复用现成 Qt 加密栈，C ABI）——**批次 7 起不再被 WinUI 3 使用**：
  登录/订阅已由原生 C# 协议层（`Engine/`：QtCrypto / ApiClient / Entitlement / AuthSession / SubscriptionService）原地完成，
  与 Qt 版字节级兼容（CNG 探针对照 HKDF-SHA256 / AES-256-GCM / HMAC-SHA256 / SHA-256 5 组向量全等；KC1. 格式与 Qt 双端互读）。
  CMake 的 `KunClientBridge` 目标仍保留给 Qt 侧/未来场景；`.gitignore` 仍屏蔽该 dll。

- 登录 / 订阅页已完全自包含（引擎 API 位预留）+ 接入侧栏/命令面板/自检（22 页全 EXIT=0）。

**下一步**
1. **C# 侧 EDL 真机验证**：批次 A 的真机闭环是用 Qt `--cli` 完成的；WinUI 3 `Engine/`（EdlTransport → SaharaClient → FirehoseClient）
   已能打开 COM3、DTR=1、被动 Hello 唤醒（测得 48 字节 Hello），`Sahara 版本 805306368` 字节错位问题
   （Hello 命令模式 → `CMD_READY` → 回读镜像上传）还没在真机上修完 —— 需要设备重新进 9008 再调一轮。
2. **A 余项**：全量刷机（QPST 包全套）**未执行**——需你明确授权且会覆盖 persist 校准数据。
3. ~~单一二进制形态~~ **已完成（批次 8）**：`dotnet publish winui3\KunClient.App -p:PublishProfile=SelfContained`
   → 单个 `KunClient.exe`（自包含 .NET + WinAppSDK + 引擎 DLL 自解包，实测可跑）。

## 6. 构建 / 运行

```powershell
dotnet build winui3\KunClient.App           # 编译
dotnet run --project winui3\KunClient.App   # 运行
$env:KC_WINUI_SELFTEST=1; dotnet run --project winui3\KunClient.App   # 无头自检（2s 自动退出）
# 框架依赖文件夹发布（推荐交付物：dist 文件夹，需目标机装 WindowsAppRuntime 2.6.5 + .NET 10）
dotnet publish winui3\KunClient.App -p:PublishProfile=FrameworkDependent -o dist-winui3
# 自包含单文件发布（SelfContained.pubxml：PublishSingleFile + WindowsAppSDKSelfContained + EnableMsixTooling）
# ⚠️ 本机 Win11 26300 在 2026-11-15 08:41 OS 更新后该模式启动即 0x800080A0（见 §7）
dotnet publish winui3\KunClient.App -p:PublishProfile=SelfContained -o publish\single
```

## 7. 已知限制

- 所有 Qt 页面均已真实化（adb/fastboot/本地 bsdtar/本地 GPT 解析），无 mock 占位页；
  **EDL 刷机协议已在 Lenovo TB-J607F（SM6150/UFS）真机**端到端验证（批次 A），UI 侧刷写闭环仍需要真机重新连过 COM3 才能验证；
- 已知缺口（与 Qt 口径一致，均不伪装为完成）：
  MTK **BROM DA 协议**未移植（MtkFlash 只做 scatter 解析 + fastboot 刷入，与 Qt 页定义的范围一致）；
  **OnePlus 私有格式**（.ofp/.ops 的 OPS/OCDT 结构）不解析 —— EDL 页只走 `adb edl <file>` 直通；
  **CloudDriver** 列表可走签名接口，下载 `.zip/.7z` 后无内部签名校验（后端只下发链接，校验需厂商签名脚本）；
  **scrcpy** 客户端不随仓库附带，需手动放 `tools/scrcpy/scrcpy.exe`；
- 🔴 **自包含单文件模式在本机 Win11 26300（Build 26300 Insider 中文家庭版，2026-11-15 08:41 重启后）启动即 0x800080A0**
  （FrameworkDependent 与 debug 版正常）；
  同日发现纯 `dotnet publish`（不带 `EnableMsixTooling`）会**静默丢弃 `KunClient.pri`**，启动即 0xC000027B——两个坑均已固化进两个 pubxml；
  可复现的产物验证：debug 22/22、FrameworkDependent 产物 22/22（见 `dist-winui3\`）；
- 框架依赖交付物 `dist-winui3\` 需要目标机装 **WindowsAppRuntime 2.6.5**（与 Qt 版本同依赖口径）；
- 登录/订阅为原生 C# 实现（与 Qt 加密栈字节级兼容），生产服务器 round-trip 已验证；
  订阅 6h 后台定时刷新已补齐（非 UI 线程，防重入）。
