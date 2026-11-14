# KunClient WinUI 3（C# / .NET）—— 整个 UI 层重写

> 目标：把现有 C++/Qt6 UI 全面替换为 **C# / .NET 10 + WinUI 3**（Windows App SDK）。
> 状态：**批次 1（本次）——EDL 页完整闭环可编译可运行（mock 业务、真串口枚举）**。

## 0. 本次实跑结论（2026-11-14）

- 技术栈：**C# / .NET 10 + WindowsAppSDK 2.6.5**（本机无 MSVC → C++/WinRT 无法编译，用户确认改走 C#）；
- 运行时：dev 机已装 WindowsAppRuntime **2.6.5** 四件套（Fwk / Main.2 / Singleton / DDLM — 之前缺 DDLM，已用官方安装包补齐）；
- 自检（KC_WINUI_SELFTEST=1）启动 → 展示 → 干净退出，**exit 0**（DeviceHome / EdlFlash 均通过）；
- 批次 1 已落地：**EDL 页完整闭环**——真实串口枚举（System.IO.Ports）+ mock 连接/读分区表/勾选/写入/擦除/一键刷机 + 手绘进度条 + 操作日志 + 自绘分区表；
- 🔴 **本机运行时的系统性控件故障**：`NavigationView` / `ListView` / `ProgressBar` 初始化必崩（combase.dll / Microsoft.UI.Xaml AV）。
  所有页面必须手搓替代：侧栏（MainWindow）、分区表（自绘 Grid）、进度条（手绘 Border 轨道）；SDK 修复后可回切。
- 引擎桥（C++ → C# P/Invoke）尚未接入，业务仍走 mock；协议层待接 Firehose/Sahara。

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
- **批次 3**：收尾：打磨主题、无障碍、安装包集成 WinUI 运行时（固定框架 或 自包含部署）、回归测试。

## 5. 引擎桥（C++ → C#）现状 / 下一步

**已跑通四条真链路**（非 mock，探针逐字节验证）：
1. SHA-256（原生 == .NET；`8318c0bc…`）；
2. GPT 解析（三分区探针 → rc=3，LBA 34-40 / 41-48 / 49-60）；
3. Sahara 协议编解码（hello_rsp 逐字一致，build/parse 往返 0x0d 匹配）；
4. UpdateService 核心（`kc_engine_range_plan`：2 MB→4 段、8 MB→上限 8 段、覆盖 100%；`kc_engine_crc32`：IEEE 检查值 0xCBF43926 一致；
   `kc_firehose_build_configure` / `kc_firehose_parse_response`：真 XML 帧编解码，ACK/NAK 探针校验）。
   接入：EDL 页「加载模拟 GPT」、EDL 连接字节入日志、About「验证引擎桥」、`Engine/NativeMethods` + `Engine/EngineBridge` 三层绑定范式
   （`RangePlan` / `Crc32` / `BuildFirehoseConfigure` / `ParseFirehoseAck` 均已封装）。

- 登录 / 订阅页已本地化（引擎 API 位预留）+ 接入侧栏/命令面板/自检（22 页全 EXIT=0）。

**下一步**
1. 把 `app/EdlWorker.cpp`/`protocol/Firehose.cpp` 接入桥（XML 帧处理 2 MiB 单帧 + 8 MiB 日志累计上限）；
2. 真机联调（EDL/FASTBOOT 通道）。

## 6. 构建 / 运行

```powershell
dotnet build winui3\KunClient.App           # 编译
dotnet run --project winui3\KunClient.App   # 运行
$env:KC_WINUI_SELFTEST=1; dotnet run --project winui3\KunClient.App   # 无头自检（2s 自动退出）
```

## 7. 已知限制

- 业务逻辑仍是 mock：引擎桥已打通，但 **Firehose/Sahara 协议层还没迁入桥里**；ToolMockPage（11 页骨架）按 `ToolPageHost` 组合模式生成；
- WinUI 3 强依赖 Windows App SDK 运行时（本机已装 1.2–2.6.5 四件套；发布包需打进运行时或走自包含部署）；
  本机运行时环境下 `NavigationView` / `ListView` / `ProgressBar` 原生控件**初始化必崩**，全部页面已用自绘/手搓替代；
- 暂未做无障碍/高对比度。
