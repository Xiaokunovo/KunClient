# KunClient WinUI 3（C# / .NET）—— 整个 UI 层重写

> 目标：把现有 C++/Qt6 UI 全面替换为 **C# / .NET 10 + WinUI 3**（Windows App SDK）。
> 状态：**批次 8 完成** —— 登录/订阅全在 WinUI 3 进程内原生 C#（与 Qt 字节级兼容），
> kunawa.cn 生产 round-trip 实测；22 页自检全通过；**自包含单文件发布**打包验证通过（227MB，零运行时依赖）；A 真机联调等 EDL 设备（本机无）。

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
- **A（真机联调）**：未决——本机**无物理 EDL 9008 / FASTBOOT 设备**（`mode` 仅 COM1；
  `Get-PnpDevice -PresentOnly -match VID_05C6` 为 0 条，之前的 9008/900E 是无源陈旧条目）。
  Qt CLI 链已验证：`dist-static/KunClient.exe --cli 'auth-me'`
  输出 `authState { loggedIn:true userName:小坤ovo … licensed:true }`（stdin NDJSON 接口形态）；设备到位后按同口径验 Firehose/Sahara 全握手。
- **批次 8**：自包含**单文件**发布（`Properties/PublishProfiles/SelfContained.pubxml`：
  `PublishSingleFile` + `WindowsAppSDKSelfContained` + `EnableMsixTooling` + 引擎 DLL 自解包），产物单个 `KunClient.exe`（~227MB，零安装依赖）；
  实测 About/Login/Subscription/EdlFlash/FastbootFlash 自检 ExitCode=0（`KC_WINUI_SELFTEST=1 ... Start-Process -Wait`）。
  订阅 6h 定时后台刷新补齐（非 UI 线程，防重入）。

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
1. **A（真机联调）**：需 EDL 9008 / FASTBOOT 设备——本机没有。CLI 已验证到 `auth-me` 可用；
   设备到位后验 Firehose/Sahara 全握手 + GPT 读写闭环（Qt 侧 `dist-static/KunClient.exe --cli` 或 WinUI 3 EDL 页均可）。
2. ~~单一二进制形态~~ **已完成（批次 8）**：`dotnet publish winui3\KunClient.App -p:PublishProfile=SelfContained`
   → 单个 `KunClient.exe`（自包含 .NET + WinAppSDK + 引擎 DLL 自解包，实测可跑）。

## 6. 构建 / 运行

```powershell
dotnet build winui3\KunClient.App           # 编译
dotnet run --project winui3\KunClient.App   # 运行
$env:KC_WINUI_SELFTEST=1; dotnet run --project winui3\KunClient.App   # 无头自检（2s 自动退出）
# 自包含单文件发布（B1 交付物）：单个 KunClient.exe，目标机无需装 WindowsAppRuntime
dotnet publish winui3\KunClient.App -p:PublishProfile=SelfContained -o publish\single
```

## 7. 已知限制

- 业务逻辑多数仍是 mock；协议编解码（Sahara/Firehose）与 GPT 已迁入引擎桥，但 **真实 EDL/FASTBOOT 设备链路未端到端验证**
  （本机无 9008/FASTBOOT 设备——`mode` 仅 COM1，`Get-PnpDevice -PresentOnly -match VID_05C6` 为 0）；
- 登录/订阅为原生 C# 实现（与 Qt 加密栈字节级兼容），生产服务器 round-trip 已验证；
  订阅 6h 后台定时刷新已补齐（非 UI 线程，防重入）；
- 开发态启动仍依赖本机装有 Windows App SDK 2.6.5；**发布态已不需要**（`SelfContained.pubxml` 自包含单文件，实测可跑）；
  本机运行时环境下 `NavigationView` / `ListView` / `ProgressBar` 原生控件**初始化必崩**，全部页面已用自绘/手搓替代；
- 暂未做无障碍/高对比度。
