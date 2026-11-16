# KunClient WinUI 3（C# / .NET）—— 整个 UI 层重写

> 目标：把现有 C++/Qt6 UI 全面替换为 **C# / .NET 10 + WinUI 3**（Windows App SDK）。
> 鐘舵€侊細**鎵规 12 瀹屾垚锛堢己鍔熻兘琛ラ綈锛?* 鈥?璁剧疆鎸佷箙鍖?鍒锋満鍘嗗彶/璇婃柇涓婃姤/EDL 棰勫浠?+ ToolShell 0xc000027b 鏍规不锛汦DL 閾捐矾鎺ョ湡瀹炰覆鍙ｏ紙Sahara/Firehose 涓?Qt 绾垮瓧鑺備竴鑷达級
> MTK BROM/XFlash 鍗忚宸茬Щ妞嶏紱FDL 娴佺▼瀹炶锛汣loudDriver 涓嬭浇/瑙ｅ帇闂幆锛汣ommandConsole/About 鍏ㄩ儴鐪熷疄鐜帮紱鎵规 12锛歋ettingsStore JSON 鍖栥€丗lashHistory銆丏iagnostics銆乀oolShell 淇
> `dist-winui3\` 浜や粯鐗╋紙FrameworkDependent锛屽惈鎵规 12锛宑90cd97锛夎嚜妫€ 22/22锛汦DL/MTK 闇€鐪熸満鑱旇皟锛圠enovo TB-J607F锛屽綋鍓?9008 涓嶅湪绾匡級
> （Win11 26300 上自包含单文件启动即 0x800080A0，见 §7。）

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
- **批次 11（本次：全部功能落地）**：
  - **EDL 页真实化**：connect 走真实链路（COM 枚举 → DTR=1 → 被动/主动 Hello 唤醒 → `UploadProgrammer(queryIdentity=true)` →
    Firehose ping/configure/getstorageinfo → getstorageinfo 决定扇区大小 → GPT 读出 + 纯 C# 解析（512/4096）），
    备份勾选分区到桌面 `KunBackup-<时间戳>` 并打印 MD5；写入走 `FirehoseClient.Program`（擦除 + RAW 写入 + 哨兵验证）；
    一键刷机自动勾选非 userdata/metadata 并按固件目录逐个 `Program`；擦除走 `FirehoseClient.Erase`（首扇区前后对比护栏）。
  - **Xiaomi FDL 进入 EDL**：新 `FdlFlow` 对话框 + `Engine/XiaomiFdl.cs`：fastboot getvar unlocked → 已解锁直通 `oem edl`；
    未解锁读 blob（`getvar token` 可自定义）→ 粘 sig（十六进制 / Base64）→ 临时 bin → `fastboot stage` → `oem edl` →
    PNP 查询 + COM 列表 diff 双判据等 9008；sig 只含 sig 字节并即时删临时文件（严格对齐 Qt，blob+sig 一起送会被设备拒）。
  - **MTK 协议全移植**（`Engine/Mtk/` 12 文件）：MtkTypes / MtkTransport（usbser 115200）/ MtkBrom（回显式握手 A0 0A 50 05 +
    GET_HW_CODE / READ32/WRITE32 / SEND_DA / JUMP_DA / JUMP_DA64）/ MtkDaFile（DA 文件解析 + EMI 抠取）/ MtkDevice（SetupAPI P/Invoke + by-name 投票 + "BROM 侧只挑 Brom/Preloader" 口径）/
    MtkXflash（XFlash 线协议：12 字节包头 + 40 余条命令；sendParam 0x200 分块 + 校验；readToDevice 带干净拒绝不清会话；探测存储不毒化会话）/
    ScatterParser（经典 .txt + v6 XML）/ MtkDeviceSession（BROM→DA1→JUMP_DA→换 DA 口→XFlash→EMI→BOOT_TO DA2→SLA 状态→reset key + checksum）/
    MtkFlashPage 重写（scatter 解析 → DA 文件 → 自动匹配镜像 → 逐分区刷入 + 可选回读逐字节校验，BINREGION/PROTECTED 保护提示）。
  - **CloudDriver**：下载到桌面**大小校验**（≠ API size → 删除 + 报错）+ `tar.exe`(bsdtar) 解压 `.zip/.7z` 到桌面 `KunDriver-<name>-<时间戳>`；
    缺件失败会清理残目录。
  - **CommandConsolePage**：不再是 mini-shell  mock —— `adb shell` / `fastboot` / `cmd` 三种模式实跑，stdout/stderr 实时灌进控制台（900 行截断），输入历史 ↑/↓。
  - **AboutPage**：检查更新走真实 `/api/v2/app/version`（公开路径，无需签名握手）；版本显示修正为 2.4.0；引擎交叉验证保留。
  - **SettingsPage**：外观（Light/Dark/System）真实持久化（`Engine/SettingsStore.cs` → Windows LocalSettings），重启恢复；
    新「小米 FDL 进入 EDL」Section（三条 fastboot 命令，默认 `token`/`stage`/`oem edl`，与 Qt AppSettings 同键）。
  - **SaharaClient**：HELLO 原始头字节日志 + 映像传输模式恢复重试（WaitForHello 3 轮）+ 超时路径区分日志 —— 便于真机诊断"Sahara 版本 805306368"（即 0x30000000）这类协议层错位。
  - 诚实度：**本批次不碰真机** —— EDL/Sahara 命令模式、MTK BROM/DA 握手、EMI 抠取、DA2 XFlash 的任何行为都未在真机上验证；
    本条引用的是协议代码与 Qt 逐字节级一致的部分，真机不符的风险明确存在（README §7 已列）。

- **批次 12（缺功能补齐；c90cd97）**
  - **ToolShell 根因修复**：基类构造函数里虚调用 `BuildLeft` 时派生字段全是 null，XAML `Children.Add(null)` 以 0xc000027b（stowed exception）直接杀进程 —— CloudDriverPage 稳定复现，其余 ToolShell 工具页同属隐患；整棵视觉树改为**首次访问 `RootGrid` 时惰性构建**
  - **OS 自动更新事故处置**：2026-11-15 08:41 Win11 26300 自动更新破坏 WinAppRuntime 2.6.5 注册（新编译 KunClient 任意页面启动即 0xc000027b），经用户授权执行 `windowsappruntimeinstall-x64-2.6.5.exe --repair --quiet` 恢复；22/22 复验通过
  - **SettingsStore**：改为 `kunclient-settings.json` 原子写（替换 Windows.Storage.ApplicationData，规避未打包场景 COM 异常）
  - **SettingsPage 补齐**：主题即时生效 + 持久化 / 刷机保护（preFlashBackup、autoReboot、protectPartitions、readVersionInfo、keepUserData）/ 引擎（MTK 波特率、兼容模式、擦除哨兵 80–500ms、写后校验 off/sample/full）/ 小米 FDL 三条命令 / 「诊断与历史」入口（计数、清空、打开、生成、上报）全部真实落盘
  - **FlashHistory**：本地 `flash-history.json`（100 条）；EDL 写/擦、MTK 刷入、Fastboot flash/erase、小米线刷、OnePlus、Payload 提取全程记账
  - **EDL 刷写保护**：写前/擦除前可选 preFlashBackup → 桌面 `KunBackups-<ts>/<name>.img`（预备份失败即终止）；autoReboot 走 Firehose `power reset`（写后→重启到系统，擦除后→reset_to_edl）；刷写/校验失败均记 history
  - **Diagnostics**：OS/运行时/订阅态/最近 25 条历史 → 桌面 .txt 报告；`PostDiagnosticLogsAsync` → `/api/v2/client/logs`（签名 + Bearer）
  - **App.xaml.cs**：`UnhandledException` → 桌面 `KunClient-crash.log`；主题恢复推迟到 `Activated` 之后（规避 unpackaged 上下文 COM 异常）
  - `dist-winui3\` 已重新发布（FrameworkDependent，含本批），自检 22/22；仍需目标机 WindowsAppRuntime 2.6.5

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
1. **真机校准**：① EDL — 设备重新进 9008 (`adb reboot edl`) 后跑一轮 `KC_WINUI` 自检 + 手动 connect；
   若 HELLO 仍带 0 字节前导会从 `SaharaClient` 诊断日志看到原始头，区分是 qcusbser 驱动行为还是协议对齐；
   ② MTK — 借一台 MTK 机（BROM 握手 / DA1 上传 / DA2 引导 / scatter 下载，四轮迭代就能对齐）。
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

- 🔴 **Windows Update 2026-11-15 08:41（Build 26300）曾破坏 WinAppRuntime 2.6.5 注册**——新编译的 KunClient 任意页面启动即 0xc000027b（core / Microsoft.UI.Xaml 模块）。已用户授权 `windowsappruntimeinstall-x64-2.6.5.exe --repair --quiet` 恢复；若目标机再现同类症状，先执行同一修复，并查看桌面 `KunClient-crash.log`。

- 所有 Qt 页面均已真实化（adb/fastboot/本地 bsdtar/本地 GPT 解析）；EDL / MTK 链路已接到真实串口/USB，
  **但本机器手头没有第二台 MTK 机、EDL 写闭环这次未上机联调** —— 批次 A 只用 Qt `--cli` 验证过 SM6150 真机；
  WinUI 3 的 EDL/MTK 代码与 Qt 同构，未经你授权不盲刷 persist / oemowninfo；
- 已知缺口（与 Qt 口径一致，均不伪装为完成）：
  **Sahara 命令模式**（HELLO → CMD_READY → EXECUTE*）真机表现仍是 `Sahara 版本 805306368` 这类协议错位，
  WinUI 3 已加原始头诊断日志 + 恢复重试；设备不动的话有可能是 qcusbser 的 0 字节前导（Qt 侧经历同样桥接）；
  **OnePlus 私有格式**（.ofp/.ops 的 OPS/OCDT 结构）不解析 —— EDL 页只走 `adb edl <file>` 直通；
  **CloudDriver** 内部签名校验 —— 后端只下发链接，校验需厂商签名脚本（本批新增下载大小校验 + bsdtar 解压 .zip/.7z）；
  **scrcpy** 客户端不随仓库附带，需手动放 `tools/scrcpy/scrcpy.exe`；
  **MTK BROM 真机** —— 协议已移植（`Engine/Mtk/`）但从未上机；BROM 社区实现线格式、get_HW_CODE 值、DA2 引导
  都只在语义层与 Qt 对齐，第一次联调很可能发现 DA1 上传偏移/checksum 差；
- 🔴 **自包含单文件模式在本机 Win11 26300（Build 26300 Insider 中文家庭版，2026-11-15 08:41 重启后）启动即 0x800080A0**
  （FrameworkDependent 与 debug 版正常）；
  同日发现纯 `dotnet publish`（不带 `EnableMsixTooling`）会**静默丢弃 `KunClient.pri`**，启动即 0xC000027B——两个坑均已固化进两个 pubxml；
  可复现的产物验证：debug 22/22、FrameworkDependent 产物 22/22（见 `dist-winui3\`）；
- 框架依赖交付物 `dist-winui3\` 需要目标机装 **WindowsAppRuntime 2.6.5**（与 Qt 版本同依赖口径）；
- 登录/订阅为原生 C# 实现（与 Qt 加密栈字节级兼容），生产服务器 round-trip 已验证；
  订阅 6h 后台定时刷新已补齐（非 UI 线程，防重入）。

## 8. 鏇存柊鏃ュ織锛?.0 璧风粺涓€鐨勫啓娉曪級

闈㈠悜鐢ㄦ埛鐨勬洿鏂版棩蹇楀彧鍐欍€岀敤鎴疯兘鎰熺煡鐨勪簨銆嶏紝涓嶅啓鍐呴儴瀹炵幇锛氭帶鍒跺湪涓€灞忓唴锛屽垎鍥涙
锛堜竴銆佸叏鏂扮晫闈?/ 浜屻€佸埛鏈烘洿瀹夊績 / 涓夈€侀『鎵嬬殑缁嗚妭 / 鍥涖€佸紩鎿庯紝鏍囬鎸夌増鏈富棰樺彲鎹級锛?姣忔潯涓€鍙ヨ瘽銆佸姩璇嶅紑澶淬€佷笉瓒呰繃 20 瀛楋紱涓嶅嚭鐜版彁浜ゅ搱甯屻€佹枃浠惰矾寰勩€佸崗璁粏鑺傘€傚弬鑰冨皬绫?HyperOS 鍙戝竷璇存槑銆?
- 浠撳簱璁板綍锛歚docs/releases/<鐗堟湰>.md`
- 浜у搧鍐咃細闅忓寘 `RELEASE_NOTES.md`锛屽叧浜庨〉 鈫掋€屾洿鏂版棩蹇椼€嶅彲鐪?- 鍙傝€冭寖鏈細`docs/releases/3.0.0.md`