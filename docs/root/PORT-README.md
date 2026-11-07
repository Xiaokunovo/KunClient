# Y700 一键免解 Root —— 移植说明（技术）

> 来源：本机安装的 **Y700Remote cold v3.2.3**（`.NET Framework 4.8 WinForms`）。
> 本次把它的「一键免解 Root」功能整套移植进 KunClient（C++20 / Qt6），
> 剔除与 KunClient 重复的刷机/下载/设备识别能力，只保留 Root 相关流程。
>
> 移植方法：ilspycmd 反编译 `Y700Remote.exe` + 解密其字符串表
> （`_4[i] ^= i ^ 0xAA`），得到可读 C#；反编译产物在 `tmp/y700-decomp-clean/`，
> 逆向规范在 `docs/root/SPEC-*.md`（共 4 份、约 5000 行）。

## 1. 功能范围

| 功能 | 四代 TB322FC | 五代 TB323FU | 无极 TB324ZC |
|---|---|---|---|
| 一键免解 Root | ✅ 现场动态（读分区→修补→AVB 重签→写回） | ✅ LKM（efisp + init_boot） | ✅ ABL + efisp + init_boot |
| 管理器 | KernelSU / SukiSU / APatch | KernelSU / SukiSU | KernelSU / SukiSU |
| 槽位 | A / B / 双槽 | A / B / 双槽 | A / B / 双槽 |
| 一键恢复原版 | ✅（本地配套原包） | ❌（原工具也不提供） | ❌ |
| 写后整分区回读 SHA256 | ✅ | ✅ | ✅ |
| 管理器自动安装 | ✅ | ✅ | ✅ |
| 单独安装/补装管理器（不进 9008） | ✅ | ✅ | ✅ |
| 固件下载（内置 NDM）+ 7-Zip 解压 | ✅ | ✅ | ✅ |
| 完全离线 | ✅（55 个资源文件随包 + 校验） | ✅ | ✅ |

**一代 / 二代 / 三代（Y700 早期机型，TB9707 / TB320 / TB321）为什么没有 Root**：
Y700Remote 的机型表里虽然列了这三代（用于识别/显示），但它们 `Available=false`；
进入 Root 前的 `BE.A(facts, modelId)` 会直接抛「<机型>：<资源状态> 未请求进入 9008。」
唯一相关的 1.1.11.x 系统 Root 条目在 `root_profiles.json` 里全部是 `placeholder=true`、
`files=[]`（即「暂无配套修复文件」），也没有配套内核模块/引导/ABL 资源。
也就是说**原工具本身就没有这三代的 Root 实现**，不存在可移植的内容；要做等于从零
研发（内核/引导方案 + 实机验证），不属于「移植」。

为了和原工具界面一致（原工具 Root 页下拉里有这 6 个机型），2.1.1 起本移植也会
把四代/五代/无极之外的**一代/二代/三代列出来**，但选中后「一键免解 Root」与
「安装管理器」禁用，并显示原工具 `Bd.ResourceStatus` 原文：
「缺少本机型已核验的引导、免解 ABL 和内核适配资源，暂不能执行免解 Root。」
（RootWorker 同样按该文案拒绝，防止绕过 UI。）

**固件下载与原工具的差异**：① 进度显示不依赖 UI Automation 读 NDM 任务列表行，
改用 NDM 任务库（`NeatDB.db`）+ 临时文件大小 + status 文本；② 解压优先用随包便携版
`7z.exe`（免管理员、离线），同时保留「安装 7-Zip」按钮；③ 云盘链接（alist 分享盘）
在 45 秒未创建任务时做一次 Range 探测取最终地址重提，其余链接直接交给 NDM。

**未移植**（原工具依赖其云端/付费授权，本项目无对应服务）：
`root_profiles.json` 的「预制分路」下载型 Root 资源（69 个对象 / 309 MiB zip）与
`RootCache`、卡密授权、更新公告、NDM/aria2 下载、投屏/文件传输/整包刷机/9008 退出等
（KunClient 已有等价或更完整的能力，或与本功能无关）。

## 2. 代码结构

```
src/cpp/kc/root/
├── RootTypes.h/.cpp        enums/请求/回调/结果（UI↔worker 契约）
├── RootWorker.h/.cpp       编排：参数/资源/工作目录校验 → 建会话 → 分派 → 汇总
├── RootEdlSession.h/.cpp   9008 会话：Sahara 多镜像引导 + Firehose 配置/读写/回读/切槽/重启
├── Y700Resources.h/.cpp    资源清单（manifest.json）解析 + size/SHA256 校验 + 管理器映射
├── img/                    镜像层（纯逻辑，可单测）
│   ├── BootImage           boot/init_boot 头（v3/v4）、AVB footer（大端）、组装
│   ├── RamdiskCpio         newc cpio 解析/重建（严格校验）
│   ├── Compression         gzip / LZ4 legacy（解压完整实现、压缩按原工具 literal-only）
│   └── LkmPatcher          init→init.real + ksuinit/sukiinit + kernelsu.ko 注入与自检
├── avb/                    AVB 层（纯逻辑，可单测）
│   ├── Avb                 vbmeta 解析/验签/hash 描述符重算/重签/镜像组装
│   └── AvbKey              .NET RSA XML → CNG 私钥；AVB 公钥 blob（n0inv/rr）
└── flow/                   流程层（依赖 EDL 会话）
    ├── RootGen5Wuji        五代 / 无极执行器
    ├── GptSlot             活动槽判定 + 主/备 GPT 切槽（三代共用）
    ├── Y700DeviceCheck     机型/GPT 布局/efisp/abl/misc 校验、A/B 同系统
    ├── RootAndroid         ADB 等启动 / 安装管理器（一键流程内 + 单独补装）/ 版本核对 / 卸载重装
    └── Fourth*             四代：计划构建（AVB 重签/内核处理/ABL 分路/恢复原版）
```

下载：`kc/y700/`（`DownloadTypes` 目录解析、`NdmProtocol` NDM 本机接口协议、
`NdmEngine` 下载编排、`SevenZip` 解压）＋ `ui/pages/Y700DownloadPage`（侧栏「固件下载」）。

UI：`ui/pages/Y700RootPage.{h,cpp}`（侧栏「一键 Root」）；`ui/MainShell.cpp`
registerPages 里注册。工作线程：`RootWorker` 在 `QThread` 中阻塞执行，UI 通过
`RootCallbacks`（日志/阶段/进度/确认）交互。

**与原工具的关键差异**：原工具调外部 `fh_loader.exe` / `QSaharaServer.exe` 并解析
XML；本项目改用已有 `swt::edl` 协议栈（Sahara 多镜像 + Firehose），写入后由
`RootEdlSession::writePartitionVerified` 做「整分区回读 + SHA256 比对」。只有
APatch 的内核补丁仍调随包的 `kptools.exe`（与原工具一致）。

**进入 9008**：原工具的「进入 9008」在 RootWorker 里复刻 —— 未选择端口时，先用随包
ADB 把已开机/已授权 USB 调试的平板重启进 EDL（勾选「用 root 权限重启」时先尝试
`su -c reboot edl`，失败退化为 `adb reboot edl`），再轮询枚举 Qualcomm 9008 端口
（VID 05C6/PID 9008 或描述串），最多 90 秒；手动进入 9008 也可以直接选端口。

## 3. 资源（随包）

`src/cpp/resources/y700root/`（50.4 MiB / 55 文件，构建后复制到 exe 旁 `y700root\`）：

```
dynamic-root/   四代：kptools.exe/kpimg/ksuinit/sukiinit/ksu.ko/suki.ko/
                ksu.apk/suki.apk/apatch.apk/test-abl.bin/aosp-test-avb.xml/
                msys-*.dll + 4 个内嵌 JSON（dynamic_restore/dynamic_trust/
                root_stock_systems/dynamic_legacy_init）
gen5-root/      五代：efisp.efi、ksu/suki-android16-6.12.ko、两套 8 镜像引导
wuji-root/      无极：abl.img、efisp.efi、ko、通用八镜像引导
loader.melf     四代 Sahara 引导（image id 13）
download/       NDM 下载与 7-Zip 解压：NeatDM.exe、7zip/{7z.exe,7z.dll}、
                7z2603-x64.exe、download_catalog.json、7zip_config.json
platform-tools/ adb.exe / fastboot.exe / AdbWinApi.dll / AdbWinUsbApi.dll
                （等系统启动、装管理器、未选端口时自动 reboot edl）
manifest.json   size + SHA256（执行前逐文件校验）
README.md       来源/用途/许可说明
```

资源来源与哈希核对见 `resources/y700root/README.md`；`dynamic-root/gen5-root/wuji-root`
三个目录内文件的 size/SHA256 与 Y700Remote 自带 JSON 清单逐一核对一致
（只少了原工具的两个外部 exe，本项目不再需要）。

## 4. 安全模型

- 资源校验：每次运行按 `manifest.json` 校验 size + SHA256，缺失/损坏即停。
- 设备校验：机型 GPT 布局锚点、必需分区、efisp/ABL 容量、misc 位置、A/B 同系统、
  活动槽标记一致性；四代另做 AVB 验签、描述符内容校验、内核版本/内核补丁兼容性、
  ABL 平台证明分路。
- 写入校验：每个分区写后整分区回读并比 SHA256；切槽写主/备 GPT 后逐字节回读。
- 失败即停：任何一步失败不再继续写；工作目录保留日志与产物，便于排查。
- 写盘阶段不可取消（与原工具一致）；取消只在资源准备/读分区阶段生效。

## 5. 验证状态

- 单元测试：`kc-root-tests`（聚合目标）——
  `kc-root-rootimage-tests`（镜像层 30+ 断言）、`kc-root-rootresources-tests`
  （资源 228 断言）、`kc-root-rootavb-tests`（AVB 30+ 断言，真实 AOSP 测试密钥
  公钥 blob SHA256 硬断言）全部通过。
- 编译：MinGW-w64 GCC + Qt 6.11，`-Wall -Wextra -Wpedantic` 零警告。
- 实机：**未在真实 Y700 上做完整回归**（与原工具一样，其文档也标注多条路线
  「尚无实机成功结果」）。请在有恢复手段的前提下操作。
