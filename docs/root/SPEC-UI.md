# Y700Remote v3.2.3「一键免解 Root」UI 与交互规范（KunClient 移植用）

> 目标读者：KunClient（C++/Qt6）实现者。
> 逆向对象：`Y700Remote`（cold v3.2.3，.NET WinForms）。
> 反编译基线：`E:\flashtool\tmp\y700-decomp-clean`（类/方法名混淆，字符串已解密成明文）；原始反编译在 `E:\flashtool\tmp\y700-decomp`。
> 混淆名 → 业务名映射见 §8。文中所有引号内文案均为程序中的**精确字符串**（含标点、空格、`\r\n`），可直接抄进 Qt 的 `tr()`/`QStringLiteral()`。
> 本文只覆盖「Root 更新」页（`toolboxPage == "root"`）、其全局状态条、以及它们驱动的执行链；不改动其它文件、不涉及 git。

---

## 0. 结论摘要（先看这 12 条）

1. v3.2.3 的 Root 页**只有 3 个分组**：`设备选择`、`自动免解 BL Root`、`设备与兼容方案`；底部是**全局状态条**（阶段文字 + 百分比 + 取消按钮 + 进度条）。
2. 「一键免解 Root」= 现场动态修补（不下载预置 Root 镜像）：读机型/内核/槽位 → 进 9008 → 读实际启动分区 → 修补 + 重签 → 写回并完整回读 → 重启进系统 → **自动安装所选管理器**。
3. 「一键恢复原版」不是另一个按钮，而是把管理器下拉切到第 4 项「恢复原版」后**同一个按钮换文案**；此时槽位下拉被禁用，执行的是原包启动镜像恢复，**不装管理器、不回锁 BL**。
4. 可用的管理器只有 3 个：`KernelSU`(me.weishu.kernelsu)、`SukiSU（杂鱼）`(com.sukisu.ultra)、`APatch`(me.bmax.apatch)；第 4 项是「恢复原版」。
5. 管理器 APK 是**内置**的：`<程序目录>/bin/dynamic-root/{ksu,suki,apatch}.apk`，随 `dynamic_root_tools.json` 做长度+SHA256 自检；管理器版本硬编码（KernelSU 3.3.1/32680、SukiSU 4.2.0/40900、APatch 11224）。
6. 管理器安装**只走 ADB**：命令全部是 `<程序目录>/bin/adb.exe …`。需求提到的「内部类 c3」即源码 `global::A.c`（`A/C.cs` 的 ADB 安装器，本文简称 `c` 类；反编译里 `c3` 只是它的局部变量名），`Cd`（`C/Cd.cs`）是进程执行器。
7. 安装管理器等待条件：`adb devices` 恰 1 台 + `state=device` + `getprop sys.boot_completed == 1`，最长 10 分钟，每 2.5 s 轮询。
8. 安装成功判据：`adb install -r` 输出含 `Success`，且 `dumpsys package <包名>` 出现 `versionCode=<硬编码版本号>`；随后 `monkey -p <包名> -c android.intent.category.LAUNCHER 1` 拉起管理器。
9. **没有 BL 解锁状态检测，也没有回锁动作**——「免解 BL」靠 AVB 重签（内置 AOSP 测试密钥）与（按原系统版本）替换配套 ABL 实现。需求里假设的「BL 已解锁/未解锁」前置检查在 v3.2.3 中不存在（详见 §3.6）。
10. 刷写**不可取消**（Bj/aX/安装器均不接收 CancellationToken）；「取消」只作用于 Root 资源准备/下载/解压/文件传输。关闭窗口=最小化到托盘；托盘「退出」在任务进行中会被拒绝并提示。
11. 每个操作结束后程序**自动跳到「运行日志」页**（`b("log")`），并在「最近操作结果」卡片里落 6 步状态（package/write/readback/boot/manager/root）。
12. 旧的手动 Root 页（系统分路/版本/进入9008并更新/预下载/导入/清理缓存等）在 v3.2.3 里**已隐藏不可达**（`panel.Visible=false`），不要移植其控件；但其执行引擎仍被「一键恢复原版」复用，引擎要移植。

---

## 1. 界面规范

### 1.1 视觉与基准

| 项 | 取值 | 备注 |
|---|---|---|
| 字体 | `Microsoft YaHei UI`（WinForms 全局 11f） | 小号控件 9.5f、10f；组标题 11f 粗；页标题 25f 粗；按钮 10–10.5f 粗 |
| 主窗默认尺寸 | 1260 × 850，最小 960 × 700 | `AutoScaleMode = Dpi`，96 dpi 基准（Layout 里所有像素常量乘 `dpi/96`） |
| 文字色 `Ink` | `#20252C` | 正文/标题 |
| 次级色 `Muted` | `#5C6776` | 说明、标签 |
| 强调色 `Accent` | `#0752CD` | 主按钮、进度百分比、链接 |
| 卡片边框 | `#E2E5EA`，1px，圆角 5 | 分组容器 |
| 结果状态色 | 通过 `#1F6B40` / 失败 `#AE2323` / 待确认·已请求 `#8B5300` / 进行中 `Accent` / 其余 `Muted` | 见 §5.6（结果卡片） |

### 1.2 窗口外壳（Root 页所在的外层结构）

```
Window (1260×850, 白底)
└─ TableLayoutPanel  2 列：196px | 100%
   ├─ 左列：导航栏
   │   ├─ 品牌图 PictureBox（行高 100，内边距 24/0/24/16，Zoom）
   │   ├─ 导航列表 TableLayoutPanel：10 行 = 9 行 × 49px + 末尾 100% 填充
   │   │   页面占行：0 首页 / 1 下载与解压 / 2 整包刷机 / 3 Root 更新 / 4 远程工具
   │   │              5 运行日志 / 6 教程 / 7 空行 / 8 关于 / 9 空白填充
   │   └─ 版本标签 "v3.2.3"（9.5f，Muted，底部居中，行高 32）
   └─ 右列 toolboxMain：1 列 4 行，Padding(30,18,32,20)
       ├─ 行0 高74：页标题 Label（25f 粗，居中）→ Root 页显示 "Root 更新"
       ├─ 行1 高144：设备连接组（本页被隐藏，见下）
       ├─ 行2 百分比(100%)：页面容器 toolboxHost（各页 Dock=Fill）
       └─ 行3 高76：全局状态条（见 §1.5）
```

**设备连接组在本页隐藏**：`c()` 里 `toolboxConnectionGroup.Visible = (page=="flash" || page=="remote")`，非这两种页面时把 `toolboxMain.RowStyles[1].Height` 设为 0。因此 Root 页不显示设备状态两行、9008 端口下拉、刷新按钮——本页若需要这些信息只能通过「目标设备」下拉与「设备与兼容方案」文本区。

**导航选中态**：点导航项 → `b(page)` → 切页 + `x()`（进入 Root 页立即触发一次自动识别，见 §2.1）。

### 1.3 Root 页控件清单

页面容器：`Panel(Dock=Fill, AutoScroll=true, BackColor=White, Padding=(0,6,0,0))`，内部 `TableLayoutPanel`（1 列，`Dock=Top`，行高固定）：

| 行 | 高（默认） | 分组标题（`A.s` 卡片） | 内容构造 |
|---|---|---|---|
| 0 | 112 | **设备选择** | `K()` |
| 1 | 230 / 178（提示标签隐藏时） | **自动免解 BL Root** | `n()` |
| 2 | 234 | **设备与兼容方案** | `V()` |

> 卡片样式：白底、1px `#E2E5EA` 圆角边框、`Padding=(20,32,20,18)`、下外边距 18；标题 11f 粗，画在卡片左上（x≈23、y≈0，白底垫片盖住边框），视觉上像「浮起的小标题」。

#### 1.3.1 分组「设备选择」= `K()`（行高 112）

| 控件 | 类型 | 文案/占位 | 布局 | 选项来源 | 默认 | 启用条件 | Tooltip |
|---|---|---|---|---|---|---|---|
| `targetDevicePicker` | ComboBox，DropDownList，9.5f | 无固定文本；项为设备显示串 | 2 列：`76px` 标签 + 剩余 | `targetInventory.Targets`（ADB/9008/Fastboot 盘点结果），`ai.ToString()` = `Name??Serial??Port` + `" · "` + `(Port??Serial)` + `" · "` + `Mode`，断开时追加 `" · 已断开"` | 首项（单设备时自动） | 未 busy / 非前台操作 / 非识别中 / 无屏幕工具 / 无 Root 资源任务 / 非云端阻塞 | `多台连接时先选择序列号或9008端口；整包刷机、Root和投屏只操作这一台。` |
| 标签 | Label 9.5f，Muted | `目标设备` | 左列 | — | — | 常显 | — |

切换项的行为：保存 `selectedTarget`、刷新下拉、清空设备状态、重扫端口、`rootMatchRequested = true`（触发一次 Root 识别）。

#### 1.3.2 分组「自动免解 BL Root」= `n()`（行高 230，提示隐藏时 178）

内部 3 行：`46px` / `52px` / 剩余。三行为：

**行 0**（2 列 72% / 28%）

| 控件 | 类型 | 文案/项 | 布局 | 选项来源 | 默认 | 启用条件 | Tooltip |
|---|---|---|---|---|---|---|---|
| `rootAutoModel` | ComboBox，DropDownList，10f | 第 0 项固定 `自动识别实际机型`，其后 6 项机型（见 §7.1） | 列 0（72%），`Margin=(0,0,12,4)` | `Bd[] = BE.A()` | `0`（自动识别） | `flag2`（见 §1.4 门控） | 无 |
| `rootAutoSlots` | ComboBox，DropDownList，10f | `A 槽` / `B 槽` / `双槽 A + B`（`Bp.ToString()`） | 列 1（28%），`Margin=(0,0,0,4)` | 硬编码 `new Bp("a")`、`new Bp("b")`、`new Bp("ab")` | `0`（A 槽） | `flag2 && !isRestore` | `选择 Root 写入槽位；双槽分别提取和修补，完成后保留当前启动槽。恢复原版沿用原策略。` |

**行 1**（52px，可折叠为 0）

| 控件 | 类型 | 内容 | 说明 |
|---|---|---|---|
| `rootAutoHint` | Label，10f，Muted，`AutoEllipsis`，左上对齐 | 动态提示（见 §1.4.3） | 空字符串时 `Visible=false` 且行高 0、外层行高 230→178 |

**行 2**（3 列 42% / 32% / 26%）

| 控件 | 类型 | 文案 | 布局 | 启用条件 | Tooltip |
|---|---|---|---|---|---|
| `rootAutoManager` | ComboBox，DropDownList，10f | `KernelSU` / `SukiSU（杂鱼）` / `APatch` / `恢复原版`（4 项固定） | 列 0，`Margin=(0,4,12,4)` | `flag2` | 无 |
| `rootAutomatic` | 主按钮（Primary，Accent 填充，白字，圆角 4，粗体 10f），Glyph=`root` | `一键免解 Root` / `一键恢复原版` / `正在自动识别…` | 列 1，`Margin=(0,4,12,4)` | 见 §1.4.2 | 两种（见 §1.4.3 表） |
| `installAutomaticManager` | 次按钮（浅底 `#F4F5F7`，Accent 字），Glyph=`download`，粗体 10f | `安装管理器` / `正在安装…` | 列 2，`Margin=(0,4,0,4)` | 见 §1.4.2 | 二种（见 §1.4.3 表） |

按钮视觉细节（移植时按此实现）：扁平无边框，圆角 4px；Primary 常态=Accent、hover=Accent 加深 7%、press=加深 16%，文字白色；非 Primary 常态 `#F4F5F7`、hover `#E9F1FD`、press `#DDEAFB`、禁用 `#F6F7F9` + 文字 `#8F96A0`；Glyph 为 20px 图标，图标左、文字垂直居中，超长省略号（EndEllipsis）。

#### 1.3.3 分组「设备与兼容方案」= `V()`（行高 234）

内部 3 行：`78px` / `40px` / 剩余。

| 控件 | 类型 | 内容 | 说明 |
|---|---|---|---|
| `rootMatchDetails` | TextBox，只读、多行、无边框、白底 9.5f、垂直滚动、`AccessibleName="系统、内核和当前 Root 信息"` | 5 行文本（见 §1.4.4） | Tooltip = 自身文本 |
| `rootMatchReason` | Label 9.5f，`AutoEllipsis`，`AccessibleName="Root 推荐依据"` | `rootMatch.Summary` 或 `rootMatchNotice` 或 `请启动系统并授权 ADB 后识别。` | Tooltip = 自身文本 |
| `rootIdentify` | 次按钮，Glyph=`refresh`，10.5f | `重新识别` / `正在识别…` | 占满第 3 行；Tooltip `只读取系统、内核与 Root 线索；安装过管理器不代表内核 Root 已生效。` |
| `rootUseRecommendation` | 次按钮，Glyph=`check` | `使用推荐` | **v3.2.3 中 `Visible=false` 且未加入布局**：不要移植 |

### 1.4 启用/禁用条件与动态文案（`O()`，本页唯一权威）

#### 1.4.1 门控变量

```text
flag2 = !licenseDenied && !trayExitRequested && !busy && !foregroundOperation
        && !holdMonitorAdb && !screenToolsRunning && !rootMatchReading
        && !rootAutoReading && rootDownloadCancel == null
        && !cloudBlocked && !noticeBlocked && !IsDisposed && !Disposing
```

| 状态位 | 含义 |
|---|---|
| `licenseDenied` | 卡密授权失败（所有 Root/刷机按钮被强制禁用） |
| `trayExitRequested` | 正在退出程序 |
| `busy` | 有刷写/安装/校验/导出等主操作进行中 |
| `foregroundOperation` | 前台独占操作（云端自更新等） |
| `holdMonitorAdb` | 操作期间冻结 ADB 监视（避免抢设备） |
| `screenToolsRunning` | 投屏/传输进行中 |
| `rootMatchReading` / `rootAutoReading` | 正在识别 / 正在为「一键」做设备事实读取 |
| `rootDownloadCancel` | 有可取消的 Root 资源任务 |
| `cloudBlocked` | 云端要求强制更新 |
| `noticeBlocked` | 有待确认公告 |

#### 1.4.2 控件启用表（`O()` 原文布尔）

| 控件 | 表达式 |
|---|---|
| `rootAutoModel` | `flag2` |
| `rootAutoManager` | `flag2` |
| `rootAutoSlots` | `flag2 && !(manager 是「恢复原版」)` |
| `installAutomaticManager` | `flag2 && device!=null && device.System && serial 非空 && manager!=null && !(manager 是「恢复原版」)` |
| `rootAutomatic` | `flag2 && (a(device)==null \|\| modelMatch \|\| isGen5OrWuji) && (model==null \|\| model.Available) && (selectedModel==null \|\| detectedModel==null \|\| selectedModel.Id==detectedModel.Id)` |

其中：
- `a(device)` = 「为什么现在不能自动识别」的说明串（非 null 即不能点），见 §1.4.5。
- `modelMatch` = 设备在系统态 + 有序列号 + `BE.A(identity, 所选机型 Id)` 为真。
- `isGen5OrWuji` = 设备在系统态 + 有序列号 + 身份是五代（`BL.A`）或无极（`Bm.A`）。
- `model = 所选机型 ?? 检测到的机型`；`detectedModel = BE.A(identity)`（按型号前缀反查）。

#### 1.4.3 文案（按分支，注意求值顺序）

| 控件 | 条件 → 文本 |
|---|---|
| `rootAutomatic.Text` | `rootAutoReading` → `正在自动识别…`；否则 `isRestore` → `一键恢复原版`；否则 `一键免解 Root` |
| `rootAutomatic.ToolTip` | `isRestore` → `识别当前系统并恢复配套原包启动镜像；完整回读后进入系统，不安装管理器、不回锁 BL。缺少资源或启动链不匹配时停止。`；否则 → `识别实际内核、启动签名与槽位，现场提取修补并完整回读。`（构造期初值另有一版：`识别实际内核、启动签名与槽位；使用内置管理器和工具，读取实际分区后现场修补并重签。未知底层不会套用旧镜像。`，运行时会被覆盖） |
| `installAutomaticManager.Text` | `busy && automaticManagerInstalling` → `正在安装…`；否则 `安装管理器` |
| `installAutomaticManager.ToolTip` | 可用 → `只安装上方所选管理器的内置配套版本，不刷写分区。`；不可用 → `请先选择目标平板，进入 Android 系统并授权 USB 调试，再安装管理器。` |
| `rootAutoHint.Text`（Root 分支，按顺序命中第一条） | 1) 所选机型 ≠ 检测机型 → `所选机型与连接设备不符：检测到 <检测机型 Name>`；2) 五代/无极身份 → `""`（隐藏）；3) 目标机型资源不可用 → `<机型 Name>：<ResourceStatus>`；4) 选了四代但身份未核验 → `已选择 Y700 四代；进入9008后核验 OS4 实际启动链，通过后才修补。`；5) 身份为四代且来自 attestation 属性 → `已识别原设备 Y700 四代；移植系统执行前仍核验内核、分区与签名链。`；6) 识别到 `.259` 或 .358 系 → `已识别 <SystemName> · 当前 <CurrentSlot> 槽 · 现场提取和修补`；7) 其它 → `选择实际机型和管理器；四代、五代、无极已接入，执行前核验实际底层。` |
| `rootAutoHint.Text`（恢复原版分支） | 五代/无极身份 → `当前机型尚无配套原版恢复资源，不会使用四代镜像。`；否则 → `自动匹配当前系统原包；恢复启动镜像，不回锁 BL，原有管理器应用保留。` |
| 折叠联动 | `rootAutoHint.Visible = Text 非空`；内层行高 = 52 或 0；外层行高 = 230 或 178；并同步父容器高度 |

#### 1.4.4 「设备与兼容方案」文本

识别中：
```
正在读取系统、内核与 Root 信息…
```
（`rootMatchReason` = `正在读取设备信息。`）

识别成功：
```
系统：<SystemName>
<内核：KernelRelease 或 "内核：未读取">
当前槽位：<A|B|未识别>
当前 Root：<CurrentRootSummary>
管理器提示：<ManagerSummary>
```
（`rootMatchReason` = `rootMatch.Summary`）

未识别/失败：
```
系统：尚未识别
内核：尚未识别
当前 Root：尚未识别
管理器提示：尚未识别
```
（`rootMatchReason` = `rootMatchNotice`，无则 `请启动系统并授权 ADB 后识别。`）

`Summary` 取值（`Bu.A`，与「一键」是否可用无强绑定）：
- 无极：`已识别 Y700 无极 TB324ZC，请选择上方一键免解 Root。`
- 五代：`已识别 Y700 五代；请选择上方一键免解 Root。下方预制分路保留手动选择，不自动套用。`
- 指纹多版本：`系统指纹包含多个 ZUXOS 版本，保留手动选择。` / 属性冲突：`系统属性存在版本或系统类型冲突，保留手动选择。` / 机型或启动态未确认：`机型或系统启动状态未确认，保留手动选择。`
- 识别到版本但无资源：`已识别系统版本，但暂无配套 Root 资源，保留手动选择。`；内核与已验证标识不符：`系统版本已识别；内核与已验证标识不一致，保留手动选择。`
- 匹配成功：`已匹配 <SystemName> 与配套内核；推荐仅调整选择，下载和刷入仍需另行点击。`
- ColorOS 线索：`识别到 ColorOS 线索，无法据此确认第六版 by@百年hons；请手动核对分路。`
- 其它：`没有可确认的系统版本标识，不按内核或管理器猜测分路；保留手动选择。`
- 识别异常（`b(aH)` 捕获）：`识别未完成：<异常消息>`（写入 `rootMatchNotice`）

`CurrentRootSummary` 取值（择一）：
- `Root 方式不确定：检测到 KernelSU 系模块及多个管理器`
- `Root 方式不确定：检测到多个管理器，驱动未确认`
- `Root 线索冲突：KernelSU 系模块与 <管理器名> 管理器，具体方案未确认`
- `检测到 KernelSU 系内核模块；无法区分 KernelSU / SukiSU 或确定驱动版本`
- `当前 Root 驱动未确认；模块不可见不代表未安装（GKI / APatch 等需在管理器确认）`

`ManagerSummary`：已安装管理器列表（`KernelSU`/`SukiSU（杂鱼）`/`APatch`/`Magisk` 或包名，可带 ` <版本名>（<versionCode>）`）用 `、` 连接，尾部追加 `（仅已安装应用线索）`；无已知管理器时：`未发现已知管理器应用（不代表没有 Root）` 或 `管理器应用信息不可读取`。

#### 1.4.5 `a(device)`：不能自动识别的原因（同时决定按钮禁用）

| 条件（按序） | 返回文本（非 null 即禁用按钮） |
|---|---|
| 设备对象为 null | `请连接平板，启动 Android 系统并允许 USB 调试。` |
| 在 9008（`Port!=null \|\| Ready \|\| Text` 以 `9008 已连接` 开头） | `9008 模式无法读取系统和内核；请进入系统后识别。` |
| 非系统态或序列号为空 | `<设备状态文本 或 "设备未就绪">；请在系统启动且 ADB 授权后识别。` |
| 身份是五代（`BL.A`） | `null`（允许；后续由 Ba/plan 校验） |
| 身份 null 或非 Y700 | 其它联想机型 → `机型不匹配；自动识别暂不可用。`；否则 → `尚未确认 Y700 机型；请核对设备连接。` |
| 其余 | `null` |

### 1.5 全局状态条（所有页面共用，Root 页尤其重要）

位置：`toolboxMain` 第 3 行，高 76，`Padding=(0,12,0,0)`；分两行：文字行（占满剩余，约 50px）+ 14px 高的进度条。

| 控件 | 类型 | 规格 | 内容 |
|---|---|---|---|
| `phase` | Label 9.5f，左对齐、垂直居中、`AutoEllipsis`，白底，Tooltip=自身文本 | 占剩余宽度（AutoSize 关闭） | 阶段文案（`phase.Text`），初始 `就绪`；所有执行阶段文案见 §5.4 |
| `toolboxPercent` | Label 12f 粗，Accent，右对齐，`Margin=(0,0,20,0)`，`AccessibleName="当前阶段进度"` | 80px 列 | `<progress.Value>%`（无小数） |
| 取消按钮 | 次按钮克隆（文本/可用性实时同步 `pauseDownload`），`Glyph=download` | 138px 列 | `取消操作` / `取消传输` / `取消解压`；点击先 `b("downloads")` 跳到下载页再触发原按钮 |
| `progress` | 进度条（自定义 q 控件），`Dock=Fill` | 14px 行 | 0–100，整数；语义见 §5.5 |

> 取消按钮的 Tooltip：`取消 Root 资源准备、下载等待、解压或文件传输；NDM 下载请在 NDM 中暂停。刷写期间不可中断。`

### 1.6 明确「不要移植」的隐藏旧控件

以下控件在 v3.2.3 仍被构造、仍参与启用逻辑，但所在容器 `Visible=false` 且未挂到可见窗体，用户不可达：

`rootCategory`（系统分类）、`rootBranch`（系统分路）、`rootVersions`（版本）、`updateRoot`（进入9008并更新）、`install`（旧安装管理器）、`rootResourceState` / `rootPrefetch` / `rootImport` / `rootClearCache`（资源缓存区）、`rootUseRecommendation`（使用推荐）。

Qt 侧只需实现 §1.3 的可见控件；**不要**把「系统分路/版本下拉」画进 Root 页。但「一键恢复原版」内部复用的执行链必须实现（§2.6、§5.3）。

---

## 2. 交互流程

### 2.1 进入页面（自动识别）

1. 点击左侧导航「Root 更新」→ `b("root")` → 页标题变 `Root 更新`、显示 `control4`、`c()` 把设备连接组高度置 0。
2. `x()`：置 `rootMatchRequested=true`；若句柄有效且当前无轮询/识别/忙 → `BeginInvoke → await M()`。
3. `M()` → `A(X,false)` → `X()`：再次确认非退出/非忙/非冻结 ADB/无 Root 资源任务 → `if(!devicePollRunning) await j()`。
4. 同时，3 s 定时器 `deviceTimer`（构造时设置 `Interval=3000`，`Shown` 后启动）持续调用 `j()`：
   - 刷新「目标设备」下拉（`k()`）；
   - 刷新设备/机型状态标签（若本页可见）；
   - `await b(state)`：设备事实变化时自动识别 Root 方案；
   - `S() / v() / O()` 刷新本页可用性。
5. `b(aH)` 自动识别规则：设备就绪（系统态、有序列号）、非识别中、非忙、非 9008、非云端阻塞 → 若「设备 key 变了 / 有请求 / 距上次尝试 ≥60 s」则执行 `rootFactsReader(serial)` + `Bu.A(facts, aw.A())`，写入 `rootMatch`；异常写 `rootMatchNotice = "识别未完成：" + ex.Message`。识别期间 `rootMatchReading=true`（「重新识别」变 `正在识别…`，本页多数按钮禁用）。
6. 识别成功后，§1.4.4 文本刷新；`rootAutoHint` 可能显示 `已识别 <SystemName> · 当前 <A|B> 槽 · 现场提取和修补`（仅 .259/.358 系）。

时序要点（Qt 实现建议）：
- 设备轮询 3 s 一次；识别是「按需 + 变化触发 + 60 s 过期」，不要每次轮询都重扫系统属性。
- 识别属于**只读**操作：不发重启、不写分区、不下载；UI 必须保证「重新识别」在任何执行态下都不可点。

### 2.2 选择（机型/槽位/管理器）

1. `rootAutoModel`：默认 `自动识别实际机型`；手动选机型只用于「移植系统/身份未核验」场景。切换后仅重算提示与可用性（`O()`），不触发刷写。
2. `rootAutoSlots`：`A 槽`（默认）/`B 槽`/`双槽 A + B`。切到「恢复原版」时该项整体禁用（值保留但不生效）。
3. `rootAutoManager`：
   - 选 1–3 项：按钮文案 `一键免解 Root`；槽位可用；「安装管理器」可用（需设备在系统态）。
   - 选第 4 项「恢复原版」：按钮文案 `一键恢复原版`；槽位禁用；「安装管理器」禁用；提示文案切到恢复分支（§1.4.3）。

### 2.3 点击「一键免解 Root」

#### 2.3.1 前置闸门（`l()` → `A(o,true)`）

1. `A(true)`：卡密校验（`H.A()`）。失败 → `licenseDenied=true`、按钮全禁用、弹 **`卡密授权`** MessageBox：`<H.Message>` + `\r\n在“关于 → 卡密授权”中重新验证。`，流程终止。
2. 设备会话绑定 `aK.A(c(true))`：
   - 多台设备未选 → 抛设备会话异常 `检测到多台设备，请先在“目标设备”中选择只操作哪一台。` → 写入 `phase` 与 `rootMatchNotice`，静默结束（不弹框）。
   - 未选目标 → `尚未选择目标设备，请等待连接列表刷新后选择设备。`（同上静默）。
3. `o()` 自身再校验：`rootAutomatic.Enabled`、`Z()`（见 §3.1）、管理器选项存在。任一不满足直接 return（无提示）。
4. 管理器为「恢复原版」→ 走 §2.6。

#### 2.3.2 事实读取与方案生成（`o()`，界面进入「识别中」）

1. `rootAutoReading = true; rootMatchReading = true; t(); v();`
   → 按钮变 `正在自动识别…`（禁用）、槽位/机型/管理器禁用、「安装管理器」禁用、「重新识别」变 `正在识别…`。
2. `rootAutoHint.Text = 正在识别系统、内核与槽位…`。
3. 后台 `rootFactsReader(serial)` 读取设备事实（fingerprint/build/kernel/identity/properties/managers 等）。
4. `Ba.A(facts, 管理器包名, aw.A(), 手动机型 Id 或 null, 槽位 Id)` 生成执行方案；内部校验见 §3.2/§3.3。
5. 成功：
   - `rootMatch = Bu.A(facts, aw.A()); rootMatchNotice = null; W()`（刷新 §1.4.4 文本）；
   - 日志：`自动 Root 匹配：<SystemName>；当前 <plan.Slot 大写> 槽；写入 <plan.Slots>；方案 <Profile.label>。执行前仍核验实际启动链。`
6. 失败：`plan=null`，日志 `自动 Root 未执行：<ex.Message>`，并弹 MessageBox（标题 `自动 Root`，图标 Asterisk，正文 `ex.Message`）——**不扣任何确认、不进 9008**。
7. `finally`：`rootAutoReading=false; rootMatchReading=false; S(); v();`（恢复可用性）。
8. `plan != null` → `automaticRootExecutor`（本版恒 null）→ `A(plan)`。

#### 2.3.3 确认框

`A(plan)` → `B(plan)` 流程内，先做二次闸门（退出/忙/投屏/识别中/资源任务/`Z()`），然后弹 **唯一一次** 确认框：

- 标题：`一键 Root`
- 类型：Yes/No + `Question` 图标 + **默认按钮 = No**
- 正文（精确拼接）：

```text
<Profile.ReplacementQuestion>

写入槽位：<Slots.ToString()>
完成后启动：<Slots.A(plan.Slot) 大写> 槽[（保留当前启动槽）]
所选槽位分别提取、修补并完整回读。
```

其中：
- `ReplacementQuestion`（`aW` 属性）：
  - KernelSU：`是否更换为 KernelSU 3.3.1（32680）？`
  - SukiSU：`是否更换为 杂鱼 SukiSU 4.2.0（40900）？`
  - APatch：`是否更换为 APatch 11224？`（APatch 特例：只拼 `version_code`）
  - 规则：`"是否更换为 " + 显示名 + " " + 版本 + "？"`；显示名 = `KernelSU` / `杂鱼 SukiSU` / `APatch` / 其它=label；版本 = APatch 用 `version_code`，否则 `version_name.TrimStart('v','V') + "（" + version_code + "）"`。
- `Slots.ToString()`：`A 槽` / `B 槽` / `双槽 A + B`。
- 启动槽：单槽选择 → 所选槽；双槽 → **当前实际启动槽**（`plan.Slot`，来自 `ro.boot.slot_suffix`），并追加 `（保留当前启动槽）`。
- 用户选 No / 关闭 → 直接 return，无任何副作用（不建日志文件、不置 busy）。

> 注意：本步**没有**第二个「进入 9008」确认框。动态 Root 在 `aG.A(...)` 里传入 `confirm = (_)=>true`，故意跳过；手动页/其它入口才有那个对话框。

#### 2.3.4 执行（`B(plan)`）

0. 「是否先走 root 进 9008」：取自**「整包刷机」页「9008 工具」分组底部**的复选框 `rootEdl`，文案 `优先通过 root 进入 9008`，**默认勾选**（`rootEdl.Checked = true`），Tooltip `已有 root 时先授权 Shell；没有 su 时使用普通 ADB。`
   - 勾选时进入 9008 用 `adb shell su -c 'reboot edl'`；设备无 `su` 时自动退化为普通 `adb reboot edl`；
   - 若设备**已 root** 但未给 Shell（UID 2000）授权，会失败并提示：`未获得 Shell 的 root 权限，未发送重启命令。请在 KSU / SukiSU 的超级用户列表允许 Shell（UID 2000），然后重试。也可取消勾选 root 选项，尝试普通 ADB。`
   - 因此 Qt 移植需在「整包刷机」页保留该复选框，并让 Root 执行读取它的当前值。
1. 置位：`holdMonitorAdb=true`（冻结 ADB 监视）、`busy=true`、`logPath=null`。
2. 建操作记录：`kind="root_update"`、`title="现场免解 BL Root"`、`firmware=plan.SystemName`、`profile=plan.Profile`（结果卡片标题 = `现场免解 BL Root`）。
3. `J()`：停掉投屏进程/自动投屏（避免抢 USB）。
4. `b(false)`：全局忙 UI（本页控件经 `ae()→t()→O()` 全部禁用；刷机页按钮禁用）。本次不主动重置进度条，下一条 `status` 会把它归零。
5. `h("_root")`：新建日志文件 `<程序目录>/logs/yyyyMMdd_HHmmss_root_<4 hex>.log`。
6. `Task.Run` 内 `new Bj(command=Cd, manifest, ae.A, wait, log, status(→phase), progress, confirm=「确认实际操作」, androidWait=ac)`，调用 `bj.A(plan, preferRoot=rootEdl.Checked, 工作盘=程序目录)`。
7. Bj 内部顺序（细节见 §5.2），UI 只需要跟随 `status`、`progress`、`log` 三个回调。
8. 完成后回调链：
   - `aB.A(bj.Stage, bj.ImagesVerified, bj.SystemRequested, bj.AndroidBootConfirmed, profile.HasManager, bj.ManagerInstalled, log)`：决定是否自动清理工作目录里的临时镜像（见 §6.4）；
   - `finally` 中 `sessionPath = bj.Stage ?? log 目录`；
   - `bN.A(operation, profile, bj.WritesStarted, bj.ImagesWritten, bj.ImagesVerified, bj.SystemRequested, bj.AndroidBootConfirmed, bj.ManagerInstalled, bj.InstalledManagerSerial, 失败?)` 落 write/readback/boot/manager/root 共 5 步状态（§5.6）；
   - 若 `bj.ImagesWritten` 追加写入步骤详情：`现场生成的镜像已写入 <bj.WrittenSlots>；不使用预制 Root 包。`
   - `b(operation)` 刷新结果卡片；`A(operation, profile)` 再做只读 Root 状态探测（仅在 `manager` 步骤为 Passed 时）。
9. 成功收尾文案（按实际检测机型，见 §1.4.2 的模型判定）：
   - 四代：`现场提取、修补、签名和回读完成；配套管理器已安装。`
   - 五代：`五代 efisp 与所选槽位 init_boot 已写入并回读；配套管理器已安装。`
   - 无极：`无极所选槽位 ABL、efisp 与 init_boot 已写入并回读；配套管理器已安装。`
10. 失败：`phase.Text = "现场 Root 已停止，请查看日志。"`；日志追加 `ex.ToString()`；弹 MessageBox（标题 `自动 Root`，图标 Asterisk，正文 `ex.Message`）。
11. `finally`：统一收尾（`A(failure,false,()=>{S();v();})`）→ 复位 `busy/holdMonitorAdb/androidToolsDuringOperation`、恢复按钮、刷新结果、**自动切到「运行日志」页**（结果卡片 + 日志明细）。

#### 2.3.5 执行中的 UI 状态（必须一致）

| 区域 | 状态 |
|---|---|
| `rootAutoModel` / `rootAutoManager` | 禁用 |
| `rootAutoSlots` | 禁用 |
| `rootAutomatic` | 禁用，文本保持 `一键免解 Root`（例外：识别阶段为 `正在自动识别…`） |
| `installAutomaticManager` | 禁用 |
| `rootIdentify`（重新识别） | 禁用，文本 `重新识别` |
| `rootAutoHint` | 保持进入前的提示（识别阶段显示 `正在识别系统、内核与槽位…`） |
| `targetDevicePicker` | 禁用 |
| 左侧导航 / 其它页面 | 可切换；但刷机页所有设备/刷写按钮禁用（同一 `busy`） |
| 状态条 `phase` | 随阶段实时变化（§5.4）；`phase` 文本变化会同步 Tooltip |
| 状态条百分比 | 随 `progress` 变化；进入新的字节进度阶段时从 0 重新计（管理器安装阶段每次阶段文字先归零），旧值不会被强行清空 |
| 状态条取消按钮 | 禁用（本次任务不可取消） |
| 日志 | 每行 ADB/工具输出写入 `log` TextBox（运行日志页），含 `执行：<exe> <args>` |

### 2.4 安装管理器（单独按钮，手工补装）

按钮可用条件：`flag2 && 设备在 Android 系统态 && 序列号非空 && 已选管理器 && 非「恢复原版」`。

1. `p()` → `A(Q,true)`：卡密/云闸门 + 设备会话绑定（同 §2.3.1）。
2. `Q()`：
   - `busy=true; holdMonitorAdb=true; automaticManagerInstalling=true; logPath=null;`
   - 建操作记录 `kind="manager_install"`、`title="安装现场 Root 管理器"`、`firmware="自动免解 BL Root"`、`profile=BG.a(package)`；
   - `b(false)`（忙 UI）+ `O()`（按钮文本 → `正在安装…`）+ `h("_manager")`（日志 `<...>_manager_<4 hex>.log`）；
   - 结果步骤 `package=Running`：`正在核对内置管理器和配套文件。`
3. 后台：
   - `BG.A()` 校验 `bin/dynamic-root` 内置文件清单（长度+SHA256）→ 步骤 `package=Passed`：`内置配套资源长度和 SHA256 已核对。`
   - `new c(manifest, log, progress, confirm=a, command=Cd, status→phase, …)` → `c.A(package 名, serial, modelId)`（3 参重载，见 §4）。
4. 成功：`phase.Text = <profile.label> + " 管理器已安装；请在平板确认 Root 状态。"`（例：`KernelSU 3.3.1 · LKM 管理器已安装；请在平板确认 Root 状态。`）
5. 失败：`phase.Text = "管理器安装已停止，请查看日志。"`；日志 `管理器安装停止：<ex>`；MessageBox（标题 `安装管理器`，图标 Exclamation，正文 `ex.Message`）。
6. 收尾同 §2.3.4 第 11 条：复位忙态、恢复按钮、切到运行日志页。

> 「安装管理器」不做任何分区操作：类 `c` 内 `P_4=true` 分支会跳过槽位校验与 `aw.a`，并在成功日志里明确 `本次只安装管理器，不修改或切换分区槽位。`

### 2.5 一键免解 Root 内的「自动安装管理器」时序

一键流程**自带**管理器安装，不需要用户再点按钮；顺序固定：

```
写入选定槽位 → 完整回读校验 → 发 misc 启动 Android（SystemRequested=true）
→ 等待 Android 启动 + ADB 授权（≤10 min，每 2.5 s 探测）
→ 校验机型（手动选型时）/ 校验 ADB 序列号未变 / 校验启动槽 == 目标槽
→ adb install -r <内置 APK> → 版本核对 → monkey 拉起管理器 → percent(100)
```

UI 变化点：`SystemRequested` 之后 `phase` 依次出现 `等待系统启动和 USB 调试授权…` → `正在安装 <label> 管理器…`；此时状态条仍不可取消；无额外弹框（除签名冲突时的卸载确认，见 §4.5）。

### 2.6 「一键恢复原版」分支（与免解 Root 的差异）

触发：管理器下拉 = `恢复原版` → 点按钮（文案 `一键恢复原版`）。

#### 2.6.1 差异总表

| 项 | 一键免解 Root | 一键恢复原版 |
|---|---|---|
| 按钮文案 | 一键免解 Root | 一键恢复原版 |
| 槽位下拉 | 可用 | **禁用**（沿用原策略，实际只写 A/当前槽） |
| 安装管理器按钮 | 可用 | **禁用** |
| 执行内容 | 现场提取→修补→重签→写入→回读→进系统→装管理器 | 用配套原包启动镜像**覆盖恢复**，回读通过→进系统；**不装管理器、不回锁 BL**，保留已有应用 |
| 管理器选项参与 | `BG.a(package)` 生成动态 profile | 不使用（profile 由 `Bc.A` 从内置 `root_profiles.json` 选 restore 项） |
| 适用机型 | 四/五/无极 | **仅四代**；五代/无极直接拒绝（见 §3.5） |
| 确认框 | `一键 Root` + 槽位/启动槽/回读说明 | `恢复原版` + 「仅恢复对应原包启动镜像，不回锁 BL；已有管理器应用保留。」 |
| 阶段文案 | §5.4.1 | §5.4.3 |
| 结果 kind/title | `root_update` / `现场免解 BL Root` | `restore` / `恢复原包` |
| 结束 phase | 三机型分文案（§2.3.4） | 四分支（§5.4.3 末段） |

#### 2.6.2 流程

1. `P()`：`rootAutoReading=true; rootMatchReading=true; t();`、`rootAutoHint.Text = 正在匹配原版系统与恢复资源…`。
2. 后台 `rootFactsReader(serial)` → `Bc.A(facts, 手动机型Id)`：内部要求机型=四代、`official_*` 系统、唯一 restore profile、`CanApply`、`CurrentSlot ∈ {A,B}`；失败见 §3.5。
3. 交叉校验：`facts.Serial != 请求 serial` → `识别设备与所选目标不一致，停止恢复。`
4. 成功日志：`原版恢复匹配：<SystemName>；当前 <Slot> 槽。执行前仍核对实际启动链和完整镜像。`
5. 失败：日志 `恢复未执行：<ex.Message>`；MessageBox（标题 `恢复原版`，Asterisk，正文 `ex.Message`）；不继续。
6. `finally` 复位识别标志 → `S(); v();`。
7. `plan != null` → `A(plan.Profile, plan)`（`automaticRestoreExecutor` 本版恒 null）：
   a. 闸门：退出/忙/投屏/识别中/资源任务/参数无效 → return；
   b. 确认框：标题 `恢复原版`，正文 `<ReplacementQuestion>` + `\n仅恢复对应原包启动镜像，不回锁 BL；已有管理器应用保留。`；Yes/No，默认 No。
      `ReplacementQuestion` 对 restore profile = `是否恢复 <version_name> 的原包初始状态？` + `\n恢复后进入系统，不安装 Root 管理器。`；例（.358）：
      ```text
      是否恢复 ZUXOS 1.5.10.358 的原包初始状态？
      恢复后进入系统，不安装 Root 管理器。
      仅恢复对应原包启动镜像，不回锁 BL；已有管理器应用保留。
      ```
   c. 资源准备 `A(profile)`（本地校验 → 云端下载 → 手工「选择配套原版恢复离线资源」目录）：
      - 取消选择目录 → `phase.Text = "已取消恢复资源选择；未进入9008或写入。"` 并 return；
      - 资源到位 → 进入 d；
   d. 执行 `aX(…)`（内部按 `system_id` 分派到具体恢复链），UI 只看回调：
      - 进入后主界面先写 `phase.Text = "核对 " + profile.label`（例：`核对 恢复原版`，restore profile 的 label 即「恢复原版」）；
      - 阶段文案见 §5.4.3；
   e. 成功收尾（四分支，按 `verified` / `restore_original` / `HasManager` 组合）：
      - 未回读成功（实际是"取消/未写入"）：`更新已取消，设备保持9008。`
      - 非恢复且已验证：`分区回读和管理器安装完成；请在平板确认内核 Root 状态。`
      - 恢复且 HasManager：`原包初始状态和配套管理器已恢复。`
      - 恢复且无管理器：`原包启动镜像已恢复并请求进入系统；不安装 Root 管理器。`
   f. 失败：`verified ? "分区校验已通过；启动或管理器步骤未完成，见日志。" : "Root 更新已停止，见日志。"`，日志 `Root 更新停止：<ex>`，MessageBox（标题 `操作停止`）。
8. 收尾：`finally` 里若本次是「Root 更新」（旧手动入口，`plan==null`）且回读通过，才把 profile id 写入 `last_root.txt`（一键恢复原版**不写**）；无论成败，最后都刷新一次 9008 端口列表。

### 2.7 状态机（Root 页主控件）

```text
[无设备] --设备出现/轮询--> [识别中] --成功--> [已匹配/可执行]
   ^                          |--失败--> [识别失败(notice)] --重试/60s/设备变化--> [识别中]
   |
[执行中(忙)] <-点一键+确认-- [已匹配/可执行]
   |--成功--> [完成: 管理器已安装] --自动跳运行日志页
   |--失败--> [已停止: 看日志]   --自动跳运行日志页
[执行中] --关闭窗口--> 隐藏到托盘（任务继续）
[执行中] --托盘退出--> 拒绝并提示
```

---

## 3. 前置检查与拒绝条件（含精确提示）

> 通用规则：所有校验失败都**不进入 9008、不写入**；多数在「识别/方案生成」阶段抛出，表现为「日志 + MessageBox（标题随入口：`自动 Root` / `恢复原版`）」或「phase + rootMatchNotice 静默」。

### 3.1 全局闸门（`Z()`，按序）

| # | 条件 | 表现 |
|---|---|---|
| 1 | 卡密校验失败 | `licenseDenied`；全部操作按钮禁用；MessageBox `卡密授权`：`<H.Message>` + `\r\n在“关于 → 卡密授权”中重新验证。` |
| 2 | 有待确认公告 `noticeBlocked` | 弹公告（`aJ()`）后返回 false，不执行 |
| 3 | 云端检查未就绪（`cloud==null` 且更新可用） | MessageBox `需要检查更新`：`更新检查尚未就绪。` |
| 4 | 正在检查云端 | 静默返回 false |
| 5 | 云端要求强制更新 `cloudBlocked` | `phase = <cloudMessage> + "；等待重新检查云端更新。"`；若存在必须更新版本 → 弹 `必须更新`：`<cloudMessage>。现在下载并安装？`（OK→下载并重启程序；Cancel→关闭程序） |
| 6 | `busy` | 返回 false |

### 3.2 设备/机型检查（按钮可用性 + `Ba.A`/`BE.A`）

| # | 条件 | UI 表现 | 抛出的文案 |
|---|---|---|---|
| 1 | 未连接设备 | 按钮禁用；提示见 §1.4.5 | 方案生成前即被 `a(device)` 挡住 |
| 2 | 设备在 9008 | 禁用 + `9008 模式无法读取系统和内核；请进入系统后识别。` | 方案生成前被挡住；若绕过则 `Bj.A` 抛 `请先进入 Android 并授权 ADB 后执行自动 Root` |
| 3 | ADB 未授权/未启动完成 | 禁用 + `<状态文本>；请在系统启动且 ADB 授权后识别。` | — |
| 4 | 多台设备未选择 | 按钮可用但点击后静默 | `检测到多台设备，请先在“目标设备”中选择只操作哪一台。`（写入 phase+notice） |
| 5 | 未选目标设备 | 同上 | `尚未选择目标设备，请等待连接列表刷新后选择设备。` |
| 6 | 机型无法识别/非 Y700 | 按钮禁用（§1.4.5） | `未识别受支持的 Y700 机型，请重新选择；自动免解仅提供 Y700 机型。` |
| 7 | 手动机型与检测机型不符 | 按钮禁用 + 提示 `所选机型与连接设备不符：检测到 <名称>` | `选择的 <所选机型 Name> 与检测到的 <检测机型 Name> 不一致，请重新选择。未请求进入9008。` |
| 8 | 机型无配套资源（`Available=false`） | 按钮禁用 + `<机型>：<ResourceStatus>` | `<机型 Name>：<ResourceStatus> 未请求进入9008。`（`ResourceStatus` 见 §7.1） |
| 9 | 四代身份未核验（仅手动选型/移植系统） | 允许点，提示 `已选择 Y700 四代；进入9008后核验 OS4 实际启动链，通过后才修补。` | 需要确实不匹配时才抛：`尚未核验 TB322FC 身份，不能仅凭手动选择使用四代资源。` |
| 10 | 四代但内核不是 `6.6.118-android15-8-g350f378eb496-ab14943902-4k` | 按钮可用但方案生成失败 | `当前内核的现场修补兼容性未验证，请使用手动方式；GKI 不能通过原分区现场生成。` |
| 11 | 五代/无极身份变化 | — | `五代 A/B 槽位未确认，未请求进入9008。` / `无极 A/B 槽位未确认，未请求进入9008。` / `五代设备身份变化，未请求重启。` / `无极设备身份变化，未请求重启。` |
| 12 | 其它联想机型 | 禁用 + `机型不匹配；自动识别暂不可用。` | `请连接 Y700 四代，进入系统并授权 USB 调试；其他联想机型的引导和 ABL 配置尚未接入。` |

### 3.3 槽位检查

| # | 条件 | 文案 |
|---|---|---|
| 1 | 槽位下拉传入非法值（仅内部） | `请选择 A 槽、B 槽或双槽。` |
| 2 | 当前 A/B 槽位未识别（四代） | `当前 A/B 槽位未识别，未请求进入9008。` |
| 3 | 五代/无极槽位未确认 | `五代 A/B 槽位未确认，未请求进入9008。` / `无极 A/B 槽位未确认，未请求进入9008。` |
| 4 | ADB 槽位与实机 GPT 路由不一致（四代） | `Android 槽位与实际 GPT 路由不一致，停止提取后的修补` |
| 5 | 五代/无极 ADB 与 GPT 槽位不一致 | `五代 ADB 与 GPT 槽位不一致，未写入。` / `无极 ADB 与 GPT 槽位不一致，未写入。` |
| 6 | 双槽但 A/B 底层系统不同 | `A/B 底层系统不同，所选槽位不属于当前系统；未写入 Root。` |
| 7 | 写回目标与所选槽位不一致 | `Root 写入目标与本次所选槽位不一致，未授权写入。` |
| 8 | 启动后槽位 ≠ Root 目标槽（装管理器前） | `启动后槽位 <实际大写> 与本次 Root 目标 <目标大写> 不一致，停止安装管理器，请检查启动链。` |

### 3.4 资源/工具检查

| # | 条件 | 文案 |
|---|---|---|
| 1 | 内置动态 Root 工具缺失/损坏 | `内置动态 Root 工具缺失或损坏：<文件名>` |
| 2 | 程序配套文件被替换 | `程序配套文件损坏或被替换：<文件名>。请重新完整解压程序包。` |
| 3 | 内置 APK/配套资源缺失或哈希不符（`aw.a`） | `Root 配套文件缺失或损坏：<文件名>。请重新下载或导入配套资源。` |
| 4 | 动态管理器包名不受支持 | `未选择支持的管理器。` |
| 5 | Restore profile 无管理器（却要求装） | `恢复原包选项没有需要安装的 Root 管理器。` |
| 6 | 可选方案为空 | `所选系统版本暂无 Root 更新文件，请先选择已有配套文件的选项。` / `Root 配套文件定义为空。` |
| 7 | 所选 Root 选项与内置定义不一致 | `Root 选项与内置版本不一致。` |
| 8 | 工作盘不满足 | 四代：`现场修补工作磁盘需要 NTFS 和至少 3 GiB 空闲`；五代/无极：`现场修补需要 NTFS 与至少 3 GiB 空闲。`；恢复链：`Root 更新工作磁盘需为 NTFS 且至少有 3 GiB 空闲，尚未连接或写入设备。` |
| 9 | 现有 9008 多台 | `检测到多台 9008 设备。请核对目标设备。` |
| 10 | 9008 等待超时 | `60 秒内未检测到 05C6:9008 USB。请检查 USB 连接和当前固件是否支持 EDL 命令，必要时使用实体按键进入9008。尚未开始刷写。`；有 USB 无 COM：`已检测到9008 USB，但等待最多60秒后仍没有 COM 串口。请安装9008驱动并刷新端口；无需重复重启。尚未开始刷写。` |
| 11 | 已在 9008 想走一键 | `自动 Root 需要在 Android 系统中重新识别设备，当前已在9008，请使用手动选择。`（`aG.A` 内；真实一键流程在生成方案前就被挡住） |
| 12 | 移植系统 ABL 未通过 OS4 核验 | `移植系统实际 ABL 不属于已核验 OS4；未授权刷写。` |
| 13 | 启动分区容量异常 | `实际启动分区容量不支持自动修补：<分区名>` |

### 3.5 「一键恢复原版」专属拒绝

| # | 条件 | 文案 |
|---|---|---|
| 1 | 机型不是四代 | `当前机型尚无已核验的原版恢复资源，不能使用四代镜像。请提供对应版本的完整原包。` |
| 2 | 未进系统/未授权 | `请先进入 Android 并授权 USB 调试，再识别恢复版本。` |
| 3 | 未确认配套原版方案 | `未确认当前系统的配套原版恢复方案。<Summary> 不会按管理器或内核名称猜测原包。` |
| 4 | 无唯一 restore 资源 | `当前系统缺少唯一的原版恢复资源，尚未进入9008。` |
| 5 | 序列号与识别不一致 | `识别设备与所选目标不一致，停止恢复。` |
| 6 | 资源准备被取消 | `已取消恢复资源选择；未进入9008或写入。` |
| 7 | 资源准备失败 | MessageBox 标题 `Root 资源未就绪`（见 §5.4.4） |

### 3.6 关于「BL 已解锁 / 未解锁」

**明确结论：v3.2.3 不存在 BL 锁状态读取、判断或回锁逻辑。**

- 全工程没有任何读取 `ro.boot.verifiedbootstate` / `ro.boot.flash.locked` / `getprop ro.secureboot` 之类属性的代码；也没有「BL 未解锁→拒绝」「BL 已解锁→提示」的分支。
- 「免解 BL」实现方式：用内置 AOSP 测试密钥（`BG.TestKeyHash=7728e30f…defef6`）+ 配套 ABL/AVB 描述符重签，使启动链可在**未解锁 BL** 的机器上通过校验；因此流程不需要解锁，也**不回锁**。
- 与「锁」相关的唯一间接行为：
  1. 四代原系统会读 `vbmeta_system` 里的 `*.fingerprint` 判断原系统版本，决定走「保留原 ABL/直接签名」还是「替换配套 ABL + 新版签名」（`Bb.Legacy`，阈值 `1.5.10.183`）；不匹配时抛：`签名系统指纹不属于四代原系统。` / `Android 识别版本与所选槽位的签名系统版本不符；未开始刷写。` / `原系统签名缺少 vbmeta_system。`
  2. 恢复原版路径会校验 ABL 归属：`HyperOS4 v1 必须保留该移植包的配套 ABL；现有 ABL 不匹配，已停止写入。`
- 因此移植到 KunClient 时：**不要**新增 BL 锁状态前置检查（与源实现不一致）；若要加，必须作为「可选增强」并且在 UI 上明确区分，不能改变现有文案与流程。

---

## 4. 管理器安装细节

### 4.1 进程与命令

- 执行器：`Cd`（`C/Cd.cs`）→ `System.Diagnostics.Process`，`UseShellExecute=false`、`CreateNoWindow=true`、重定向 stdout/stderr、逐行 `log()`（首行日志固定 `执行：<exe 文件名> <args>`）、超时 `Process.Kill()`。
- 工具：`<程序目录>/bin/adb.exe`；工作目录：Root 流程用本次工作目录 `Stage`，单独安装管理器用程序目录。
- 命令序列（`A/C.cs` 的 `c` 类，主实现 `A(aW profile, serial, targetSlot, Ba plan=null, managerOnly=false, modelId=null)`）：

| 序 | 命令（参数示意） | 超时 | 说明 |
|---|---|---|---|
| 1 | `adb.exe devices` | 60 s | 正则 `^(\S+)\s+(device\|unauthorized\|offline\|recovery\|sideload)\s*$` 逐行匹配；>1 台 → 失败 |
| 2 | `adb.exe -s <serial> shell getprop sys.boot_completed` | 60 s | 结果 `trim()=="1"` 才算系统启动完成 |
| 3 | `adb.exe -s <serial> install -r <APK 绝对路径>` | 180 s | 必须含 `Success`；冲突时见 §4.5 |
| 4 | `adb.exe -s <serial> shell dumpsys package <包名>` | 60 s | 必须匹配 `versionCode=<硬编码版本号>\b` |
| 5 | `adb.exe -s <serial> shell monkey -p <包名> -c android.intent.category.LAUNCHER 1` | 60 s | 拉起管理器首页（失败不抛异常） |

### 4.2 等待 Android 启动的算法（精确）

```text
phase/status ← "等待系统启动和 USB 调试授权…"   (同时 percent(0))
androidWait()                                    // 通知主界面：操作期间放开 Android 工具
log("等待系统启动及 USB 调试授权（最多 10 分钟）。请在平板上解锁屏幕并允许这台电脑调试。")
text ← null; sw ← Stopwatch.Start()
while sw < 10 min:
    out ← adb devices (60s)
    rows ← 正则匹配的 (serial,state) 列表
    if rows.Count > 1: 抛 "发现多台 ADB 设备，停止安装。请只连接刚刷机的 Y700，然后点击“安装管理器”。"
    if rows.Count == 1 and rows[0].state == "device":
        s ← rows[0].serial
        if 期望序列号 != null and s != 期望序列号: 抛 "系统启动后 ADB 序列号发生变化，停止安装管理器，请核对目标平板。"
        if adb -s s shell getprop sys.boot_completed == "1": text ← s; break
    text ← null; sleep(2500ms)
if text == null:
    managerOnly ? 抛 "尚未确认目标平板启动及 ADB 授权。进入系统、开启 USB 调试并允许后再安装管理器。"
                : 抛 "刷写已完成，但尚未获得 ADB 授权。完成平板初始化并开启 USB 调试后，点击“安装管理器”，不用重刷。"
AndroidBootConfirmed ← true
InstalledManagerSerial ← text
```

紧接着的校验：

| 场景 | 动作 | 失败文案 |
|---|---|---|
| 单独安装管理器（managerOnly） | 读设备身份 `aL`：`BE.A(aL)` 得检测机型、`BE.A(手动机型Id)` 得选择机型；两者都存在且 Id 不同 → 失败；检测不到机型且不满足 OS4 移植系统放宽条件 → 失败 | `所选机型与目标设备不符，停止安装管理器。` / `尚未识别目标 Y700 机型，请重新识别；OS4 移植系统可先选择实际 Y700 四代机型。` |
| 一键流程（plan 非空） | `plan.A(command, serial)`：重读事实，校验 serial/fingerprint/kernel/机型；再 `BP.A(command, serial)` 读当前槽 | `刷后设备、系统或底层内核发生变化，停止管理器安装。` / `启动后槽位 X 与本次 Root 目标 Y 不一致，停止安装管理器，请检查启动链。` |
| 内置离线 profile（无 plan 且非 managerOnly） | 按 `system_id` 分派 `BN/BA/aZ/ay` 各自的启动核验；否则校验内核串含 `6.6.118-android15-8` | `ADB 设备的内核不是此第六版，停止管理器安装，请核对连接的平板。` |

### 4.3 APK 路径来源

| 场景 | APK 路径 |
|---|---|
| 一键动态 Root（Bj） | `plan.Profile.apk_path` 绝对路径 = `<程序目录>/bin/dynamic-root/{ksu.apk\|suki.apk\|apatch.apk}` |
| 单独「安装管理器」 | 同上（`BG.a(package)` 生成 profile 的 `apk_path`） |
| 旧手动/恢复链（自带管理器） | `aw.A(profile.apk_path)` = Root 资源缓存目录下的相对路径解析（例如 `root_profiles/ksu330/manager.apk`） |

内置文件清单校验：`BG.A()` 读取程序内嵌 `dynamic_root_tools.json`，逐项比对 `<Base>/bin/dynamic-root/<name>` 的**长度与 SHA256**；不一致 → `内置动态 Root 工具缺失或损坏：<name>`，流程在写任何分区前终止。

### 4.4 包名与版本（硬编码）

| 下拉项 | 包名 | 版本名 | versionCode | APK |
|---|---|---|---|---|
| KernelSU | `me.weishu.kernelsu` | `3.3.1`（label `KernelSU 3.3.1 · LKM`） | 32680 | `bin/dynamic-root/ksu.apk` |
| SukiSU（杂鱼） | `com.sukisu.ultra` | `4.2.0`（label `SukiSU 4.2.0 · LKM`） | 40900 | `bin/dynamic-root/suki.apk` |
| APatch | `me.bmax.apatch` | `11224`（label `APatch 11224`） | 11224 | `bin/dynamic-root/apatch.apk` |

APatch 额外：`auth_mode="official-signature-uid"`，成功后日志提示 `APatch 使用配套官方签名认证，无需填写 SuperKey。若首页显示 AndroidPatch 未安装，可在管理器内完成安装；若内核补丁仍未安装，请反馈本次日志。`

### 4.5 签名冲突（VERSION_DOWNGRADE / UPDATE_INCOMPATIBLE）

`adb install -r` 输出不含 `Success` 且含 `VERSION_DOWNGRADE` 或 `UPDATE_INCOMPATIBLE` 时，弹**确认框**（`确认实际操作`，Yes/No，默认 No，Warning 图标）：

```text
平板上已有高版本或不同签名的同包名管理器。
需要卸载 <包名>，再安装 <profile.label>。
此操作会清除原管理器应用的本地设置。

是否继续卸载并安装？
```

- 选 Yes → `adb uninstall <包名>`（须含 `Success`；不含则抛 `卸载管理器失败，请在平板上处理后补装。`）→ 重新 `adb install`（本次不带 `-r`）。
- 仍不含 `Success` → 抛：
  - 一键流程：`刷写已完成，管理器安装失败：<adb 输出>。处理提示后点击“安装管理器”。`
  - 单独安装：`管理器安装失败：<adb 输出>。处理提示后点击“安装管理器”。`

### 4.6 成功确认与收尾

1. `dumpsys package` 版本核对通过 → `ManagerInstalled=true`；
2. `monkey` 拉起管理器；
3. `percent(100)`；
4. 日志：`<profile.label> 管理器已安装并打开。请在平板首页确认 root 状态。`
5. 若有 `superkey_path`（APatch 认证密钥）：日志 `APatch 认证 SuperKey 位于：<路径>。请在管理器填写，勿公开分享。`
6. 主界面 phase：`<profile.label> 管理器已安装；请在平板确认 Root 状态。`
7. 结果步骤：`manager`（管理器安装）+ `root`（Root 状态）更新（见 §5.6）；`root` 恒为「待确认」，必须由用户在管理器首页确认，或到「运行日志 → 确认 Root 状态」做只读探测。

---

## 5. 与 BJ / Bj 执行器的字段契约

> 混淆名：`B/BJ.cs` 里有两个类——`BJ`（静态构建器，做镜像修补，对应需求里的「BJ」）与 `Bj`（执行器，对应需求里的「Bj」）。UI 只直接消费 `Bj`。

### 5.1 `Bj` 公共字段（UI 契约，`B/BJ.cs:750-770`）

| 字段 | 类型 | 何时置位 | 语义 / UI 用途 |
|---|---|---|---|
| `Stage` | string | 见 5.2 第 1 步 | 本次工作目录绝对路径（`<盘>\Y700FlashWork\<yyyyMMdd_HHmmss>_root_<8hex>` / `_gen5_root_`）；成功后 `sessionPath = Stage`，供「日志/工作区」按钮打开 |
| `TargetSlot` | string | 读到实机 GPT 后 | 本次 Root 实际启动槽（`a`/`b`）。**不是**用户选的槽位集合；用于装管理器前校验「启动槽 == 目标槽」 |
| `WrittenSlots` | string | 同上 | 用户所选槽位的展示串（`A 槽`/`B 槽`/`双槽 A + B`），写回结果步骤详情：`现场生成的镜像已写入 <WrittenSlots>；不使用预制 Root 包。` |
| `InstalledManagerSerial` | string | 管理器安装成功时 | 安装后设备的 ADB 序列号；写入结果记录 `device_serial` |
| `WritesStarted` | bool | 第一次发送 program XML 前 | 是否已进入写入阶段（结果步骤 write 的 NotReached/Unknown 区分） |
| `ImagesWritten` | bool | 最后一个目标槽的 program XML 发送完成 | 是否完成全部镜像写入 |
| `ImagesVerified` | bool | 全部目标槽完整回读 + SHA256 一致后（与 `ImagesWritten` 同时置 true） | 回读通过 |
| `SystemRequested` | bool | 已发送 misc/启动命令后 | 已请求启动 Android（此时结果步骤 boot=Requested） |
| `AndroidBootConfirmed` | bool | 类 `c` 确认 `sys.boot_completed==1` 且序列号一致 | 启动与 ADB 授权已确认（结果步骤 boot=Passed） |
| `ManagerInstalled` | bool | `dumpsys` 版本核对通过 | 管理器安装成功 |
| `authorizedSlots`（private） | string | 五代/无极流程 | 本次授权的槽位集合（仅内部校验用，UI 不消费） |

构造函数注入的 7 个回调（Qt 侧等价的信号）：

| 参数 | UI 对应 |
|---|---|
| `command : A.C` | ADB/fh_loader 执行器（`Cd`） |
| `manifest` | 内置 ROM/工具清单 |
| `probe : Func<List<aE>>` | 9008 设备枚举（结果经设备会话过滤） |
| `wait : Action` | 9008 枚举间隔（实际是 `Thread.Sleep(2000)`） |
| `log : Action<string>` | 运行日志页追加一行 |
| `status : Action<string>` | **`phase.Text = text`** |
| `progress : Action<int>` | 进度条 0–100 |
| `confirm : Func<string,bool>` | 通用确认框（标题 `确认实际操作`，Yes/No，默认 No，Exclamation）；一键流程传入「aG 进入9008 确认」但被 `(_)=>true` 短路，因此一键流程实际只剩 §2.3.3 那一次确认 |
| `androidWait : Action` | 进入 Android 阶段后调用（主界面放开 Android 工具按钮） |

### 5.2 `Bj.A(plan, preferRoot, drive, workDir?)` 内部时序（UI 关注点）

1. 开跑前校验（任一失败即抛，不会写分区）：`BG.A()` 校验内置动态工具 → `global::A.b.a(manifest)` 校验随包清单 → `plan.A(command)` 通过 ADB 重读设备事实并与识别时比对（serial/fingerprint/kernel/槽位变化 → `识别后系统、内核或槽位发生变化，停止自动 Root，请重新识别。`）→ 若检测到 9008 已连接则拒绝（`请先进入 Android 并授权 ADB 后执行自动 Root` / 五代/无极对应文案）。
2. 校验工作盘：NTFS 且 ≥3 GiB（文案见 §3.4#8）；建 `Stage`；写会话标记 `.y700-session.json`；复制 `loader.melf`。
3. `status("自动进入9008，准备提取实际启动分区…")`（四代）/ `"五代进入9008，准备高版本引导…"` / `"无极进入9008，准备专用引导…"`。
4. `aG.A(...)` 进 9008：`status` 可能来自此处：`检查 ADB 连接和设备身份…`、`等待 root 授权：请在平板上允许 Shell 超级用户…`、`已请求进入 9008，等待 USB / COM 端口…`、`9008 USB 已连接 · 等待 COM 串口就绪（n / 30）…`、`9008 已就绪 · <COM 名>`；完成后 `aS.A(...)` 建立 Firehose 会话。
5. 读 6 个 LUN 的 GPT，解析分区表；与原 `plan.Slot` 比对；失败文案见 §3.3。
6. `TargetSlot = Slots.A(实机当前槽)`；`WrittenSlots = Slots.ToString()`。
7. 双槽时先读 `vbmeta_system_a/b` 比对（§3.3#6）。
8. 逐目标槽：`status("现场提取 <A|B> 槽启动镜像，核对 AVB…")` → 按固定 8 个分区名（`boot`/`init_boot`/`vbmeta`/`vbmeta_system`/`abl`/`recovery`/`dtbo`/`vendor_boot`）从实机分区表逐一取 `<name>_<slot>`；**缺任一分区会直接抛未本地化的异常**（源实现用 `Single()`，移植时应改成友好提示）；读完后先 `status("现场修补 <A|B> 槽，并核对签名…")`，再执行 `BJ.A(...)` 现场修补+重签（内置工具与测试密钥）。
9. 逐目标槽写入 + 回读：`status("刷入现场生成的 <Profile.label> · <A|B> 槽…")`；回读不符抛 §3.3/§5.7 的异常；最后一个槽成功后 `ImagesWritten=ImagesVerified=true`。
10. 发 misc 启动 Android：`SystemRequested=true`。
11. `new c(...)` → `c.A(plan, TargetSlot)`：等待启动 → 校验 → 装管理器（§4）；`finally` 回填 `AndroidBootConfirmed/ManagerInstalled/InstalledManagerSerial`。
12. 五代/无极在 9/10 步之间额外做 init_boot/efisp/ABL 的写入与回读（阶段文案对应 §5.4.1 的五行/三行）。

### 5.3 `aX.A(profile, preferRoot, drive, workDir?, skipConfirm)`（恢复原版引擎）

- 公共字段：`Stage`（工作目录）、`WritesStarted`、`ImagesWritten`、`ImagesVerified`、`SystemRequested`、`AndroidBootConfirmed`、`ManagerInstalled`、`InstalledManagerSerial`（无 `TargetSlot/WrittenSlots`）。
- 分派：`BN.a(system_id)`（HyperOS4 v1）→ `BA.A(system_id)`（.358 系）→ `aZ.A(...)` → `system_id=="official_1.5.10.259"` → 通用（ColorOS 第六版/固定 A 槽）。
- 恢复原版（`restore_original=true` 且无管理器）走「恢复原包镜像」子链：按该 profile 写入启动分区（`boot` / `init_boot` / `vbmeta` / `abl`，具体集合由 profile 定义与「是否需替换配套 ABL」决定）→ 完整回读 → 启动 Android → `BD.A(...)` 只读确认「同一台设备进入对应系统且槽位一致」（等待期 `status("等待原版系统启动和 USB 调试授权…")`）→ `status("原包启动镜像已恢复，Android 启动已确认。")`。
- 一键恢复原版传入 `skipConfirm=true`（避免与分析确认框重复）：aX 内部那段长确认（含「将写入：…，共 N 条，只写 X 槽」）**不会出现**；长确认只在旧手动页出现。

### 5.4 `phase.Text` 全量取值表

> 说明：`phase` 是全局状态条左侧 Label；任何回调 `status(...)` 都会 `BeginInvoke` 到 UI 线程赋值。注意：**不是**每次 `status` 都会把进度归零——只有管理器安装阶段（`c` 类内部的 `A(string)` 助手）会先 `percent(0)`，Bj/aX 的阶段文字只改文字，进度由各自的字节进度对象 `y`（从 0 开始）驱动。表内 `<...>` 为运行期替换。

#### 5.4.1 一键免解 Root（Bj 路径）

| # | 来源 | 文案 |
|---|---|---|
| 1 | Bj | `自动进入9008，准备提取实际启动分区…` |
| 2 | aG | `检查 ADB 连接和设备身份…` |
| 3 | aG（仅勾选「优先通过 root 进入 9008」且设备有 su） | `等待 root 授权：请在平板上允许 Shell 超级用户…` |
| 4 | aG | `已请求进入 9008，等待 USB / COM 端口…` |
| 5 | ar | `9008 USB 已连接 · 等待 COM 串口就绪（<n> / 30）…` |
| 6 | ar | `9008 已就绪 · <端口显示>` |
| 7 | Bj（双槽才出现） | `读取 A/B 系统签名，核对所选槽位…` |
| 8 | Bj（逐目标槽） | `现场提取 <A\|B> 槽启动镜像，核对 AVB…` |
| 9 | Bj（逐目标槽） | `现场修补 <A\|B> 槽，并核对签名…` |
| 10 | Bj（逐目标槽） | `刷入现场生成的 <Profile.label> · <A\|B> 槽…` |
| 11 | c（等启动） | `等待系统启动和 USB 调试授权…` |
| 12 | c（装 APK） | `正在安装 <Profile.label> 管理器…` |
| 13 | 主流（四代成功） | `现场提取、修补、签名和回读完成；配套管理器已安装。` |
| 14 | 主流（五代成功） | `五代 efisp 与所选槽位 init_boot 已写入并回读；配套管理器已安装。` |
| 15 | 主流（无极成功） | `无极所选槽位 ABL、efisp 与 init_boot 已写入并回读；配套管理器已安装。` |
| 16 | 主流（失败） | `现场 Root 已停止，请查看日志。` |
| 17 | 五代 Bj | `五代进入9008，准备高版本引导…` |
| 18 | 五代 Bj | `读取五代所选槽位，准备现场修补…` |
| 19 | 五代 Bj | `写入五代 <A\|B> 槽 init_boot，完整回读核对…` |
| 20 | 无极 Bj | `无极进入9008，准备专用引导…` |
| 21 | 无极 Bj | `读取无极所选槽位，准备现场修补…` |
| 22 | 无极 Bj | `写入无极 <A\|B> 槽 init_boot，完整回读核对…` |

#### 5.4.2 单独安装管理器（Q 路径）

| # | 来源 | 文案 |
|---|---|---|
| 1 | c | `等待系统启动和 USB 调试授权…` |
| 2 | c | `正在安装 <Profile.label> 管理器…` |
| 3 | 主界面成功 | `<Profile.label> 管理器已安装；请在平板确认 Root 状态。` |
| 4 | 主界面失败 | `管理器安装已停止，请查看日志。` |

#### 5.4.3 一键恢复原版（P → aX 路径）

> 可达性说明：`Bc` 只选 `system_id` 以 `official_` 开头、`restore_original=true` 且**无管理器**的 profile，因此「一键恢复原版」实际只走 aX 的**分派链**（BN / BA / aZ / `.259` 四个子分派，状态文案 9–16 行），不走「固定 A 槽 ColorOS 第六版」那条**旧手动分路**（本表 3–8 行；该链只在已隐藏的旧 UI 中可达，Qt 侧不必实现，但为了文案对照一并列出）。

| # | 来源 | 是否可达 | 文案 |
|---|---|---|---|
| 1 | 主界面（进入时直接赋值） | ✔ | `核对 <profile.label>`（restore profile 的 label 就是「恢复原版」，所以显示 `核对 恢复原版`） |
| 2 | 资源准备（若缺资源，短时出现） | ✔ | `正在准备 <label>…` / `正在校验离线资源…`（流式，可能被后续阶段覆盖） |
| 2b | 资源准备取消 | ✔ | `已取消恢复资源选择；未进入9008或写入。` |
| 3 | aX 旧手动分路：固定 A 槽 ColorOS 第六版 | ✘ | `进入 / 连接 9008，准备 root 更新…` |
| 4 | 同上 | ✘ | `读取 GPT，核对四个更新分区和原包启动链…` |
| 5 | 同上 | ✘ | `正在写入所选 root 的 init_boot_a 和 vbmeta_a…` |
| 6 | 同上 | ✘ | `回读校验 · 2 个 A 槽分区` |
| 7 | 同上（逐分区） | ✘ | `回读 SHA256 核对 · <分区名>` |
| 8 | 同上 | ✘ | `Root 更新校验通过，正在请求进入系统…` |
| 9 | aX 分派链（BN/BA/aZ/`.259`） | ✔ | `进入 / 连接9008，准备 <system.label> Root 更新…` |
| 10 | aX 分派链 | ✔ | `核对 <system.label> 启动链和已有 Root 组合…` |
| 11 | aX 分派链 | ✔ | `写入 <system.label> 所选 Root 的 <A\|B> 槽配套分区…` |
| 12 | aX 分派链 | ✔ | `回读校验 · <N> 个 <A\|B> 槽分区` |
| 13 | aX 分派链（逐分区） | ✔ | `回读 SHA256 核对 · <分区名>` |
| 14 | aX 分派链 | ✔ | `分区校验通过，进入 Android 系统…` |
| 15 | aX → BD.A（restore 且无管理器） | ✔ | `等待原版系统启动和 USB 调试授权…` |
| 16 | aX 分派链（restore 且无管理器，最终） | ✔ | `原包启动镜像已恢复，Android 启动已确认。` |
| 17 | aX → c（restore 且 HasManager，如 `restore_coloros6`，仅旧手动入口可达） | ✘ | `等待系统启动和 USB 调试授权…` → `正在安装 <label> 管理器…` |
| 18 | 主界面收尾 | ✔ | `更新已取消，设备保持9008。` / `分区回读和管理器安装完成；请在平板确认内核 Root 状态。` / `原包初始状态和配套管理器已恢复。` / `原包启动镜像已恢复并请求进入系统；不安装 Root 管理器。` |
| 19 | 主界面失败 | ✔ | `Root 更新已停止，见日志。` / `分区校验已通过；启动或管理器步骤未完成，见日志。` |

#### 5.4.4 Root 资源准备（仅在需要下载/导入时短暂可见）

| 场景 | 文案 |
|---|---|
| 准备中（活动文本） | `正在准备 <label>…` / `正在校验离线资源…` / `正在清理 Root 缓存…` / 下载/解压流式状态 |
| 等待冲突 | `资源已就绪，等待当前远程工具结束…` |
| 就绪 | `所选 Root 资源已就绪，使用前将再次核验。` |
| 导入完成 | `所选 Root 离线资源导入完成。` |
| 缓存清理 | `Root 缓存已清理。` |
| 取消 | `Root 资源准备已取消，缓存和断点保留。` |
| 失败 | `Root 资源准备已停止，见日志。`（MessageBox 标题 `Root 资源未就绪`，Exclamation） |

#### 5.4.5 全局/环境类

| 场景 | 文案 |
|---|---|
| 初始 | `就绪` |
| 设备会话异常（`ak`） | 异常消息本身：`检测到多台设备，请先在“目标设备”中选择只操作哪一台。` / `尚未选择目标设备，请等待连接列表刷新后选择设备。`（同时写入 `rootMatchNotice`） |
| 云端阻塞/检查中 | `<cloudMessage>；当前任务完成后生效。` / `<cloudMessage>；等待重新检查云端更新。` |
| 退出程序（托盘） | `正在退出：取消后台任务并等待文件释放…` → `正在退出：释放本软件的辅助进程…`；失败 → `退出未完成；程序保留，请查看日志后重试。` |
| 只读确认 Root（运行日志页） | `正在只读确认 Root 状态；平板可能要求 Shell 授权…` → `Shell Root 权限已确认；具体驱动版本请在管理器核对。` / `Root 权限尚未确认，请查看结果和授权状态。` |

### 5.5 `progress` 语义

- 单位：百分比整数 `0–100`；状态条显示 `<value>%`。
- 单阶段字节进度：`y` 类按「预期总字节 / 已完成字节」递增，**上限封顶 99**，单调不回退；新的阶段会新建 `y`（从 0 开始）。
- 管理器安装阶段的每次 `status` 会先 `percent(0)`；安装成功结束 `percent(100)`。Bj/aX 的其它阶段只改文字，进度由新建 `y` 从 0 起步。
- 不存在「总进度加权」；所以进度条会在阶段切换时归零（Qt 移植必须复刻，否则用户会以为卡住）。

### 5.6 结果记录（「运行日志」页「最近操作结果」卡片）

操作记录 `bl` 的 6 个步骤键，UI 文案固定：

| key | UI 行标题 | 何时/如何置状态 |
|---|---|---|
| `package` | 刷机包校验 | 建记录时 `Passed`（配套资源已核对）/ 刷机流程 `Running→Passed` |
| `write` | 分区写入 | `bj.ImagesWritten ? Passed : (!WritesStarted ? NotReached : (失败?Failed:Unknown))` |
| `readback` | 刷后回读 | `ImagesVerified ? Passed : (ImagesWritten && 失败 ? Failed : NotReached)` |
| `boot` | 启动状态 | `AndroidBootConfirmed ? Passed : (SystemRequested ? Requested : (ImagesVerified && 失败 ? Failed : NotReached))`；单独装管理器时 `boot` = `Passed` / `NeedsConfirmation` / `Pending`（见 `A(bl,aW,c,bool)`） |
| `manager` | 管理器安装 | `!HasManager ? NotApplicable : (ManagerInstalled ? Passed : (bootConfirmed && 失败 ? Failed : NotReached))` |
| `root` | Root 状态 | `!HasManager ? NotApplicable : NeedsConfirmation`（永远不自动判 Passed） |

状态文案（`bk` → 中文）：`等待执行` / `执行中` / `已通过` / `已跳过` / `已请求` / `不适用` / `待确认` / `失败` / `未执行到` / `未知`。
颜色：Passed=绿、Failed=红、Requested/NeedsConfirmation/Unknown=警示色、Running=Accent、其它=Muted。
摘要行：`<title> · 操作未完成|操作已取消|操作进行中|流程已结束 · 仍有待确认步骤|流程已完成`。
下一步（`bN.A(bl)`）常见值：
- 失败且 write/readback 都 Passed：`分区写入及回读已通过；核对启动和 ADB 授权，管理器未安装时可使用“安装管理器”。`
- 失败且 write/readback 有一个 Failed：`保持 9008 连接，先导出诊断包；核对原因后重新刷入匹配包，请勿直接重启。`
- root=NeedsConfirmation/Unknown：`在平板管理器首页确认 Root；也可点击“确认 Root 状态”进行只读权限检查。`
- boot=Requested：`请查看平板是否完成开机，允许 USB 调试后再核对。`
- 其余：`各项已记录的步骤已完成，可导出诊断包保存结果。`

### 5.7 Bj/aX/c 的关键异常（用户可见，可作为「拒绝条件」补全）

| 异常文案 |
|---|
| `现场 Root 完整回读不符，停止后续写入和启动：<分区>` |
| `生成镜像在核验后发生变化：<分区>` |
| `生成镜像长度或 SHA256 不符：<分区>` |
| `分区回读不完整：<分区>` |
| `五代完整回读 SHA256 不符：<分区>；已停止后续写入和重启。` |
| `Root 完整回读不符：<分区>，保持9008，未请求启动。` |
| `刷后 SHA256 回读校验失败：<文件>。停止重启，请保留 9008 连接。` |
| `<工具> 执行失败或未返回完整成功标记（退出码 <n>），后续写入和重启已停止；请保留连接并查看日志。` |
| `工具等待超时，已停止流程。刷写若已开始，保持 9008 连接，不要直接重启。` |
| `9008 设备或端口改变，停止动态 Root` / `五代9008端口变化，停止操作。` / `9008目标端口变化，未发送引导。` |
| `9008目标设备、USB位置或端口变化，已停止握手恢复；未继续发送引导。` |
| `识别后系统、内核或槽位发生变化，停止自动 Root，请重新识别。` |
| `刷后设备、系统或底层内核发生变化，停止管理器安装。` |
| `设备、系统、内核或槽位在识别后改变，已停止恢复，请重新识别。` |

---

## 6. 断点 / 取消 / 关闭窗口 / 托盘退出 的保护规则

### 6.1 可取消 vs 不可取消

| 任务 | 可取消？ | 机制 |
|---|---|---|
| Root 资源准备（下载/校验/导入） | **可** | `CancellationTokenSource rootDownloadCancel`；状态条取消按钮 / 旧页「预下载所选→取消操作」；取消后 `phase=Root 资源准备已取消，缓存和断点保留。`，保留已校验缓存与下载断点 |
| 普通下载 / 解压 / 文件传输 | 可 | `backgroundDownloadCancel` / `backgroundExtractCancel` / `desktopCancel` |
| 一键免解 Root（Bj：进9008/读取/修补/写入/回读/启动/装管理器） | **不可** | 无 CancellationToken；点击取消无效（按钮禁用）；只能等待结束或失败 |
| 一键恢复原版（aX） | **不可** | 同上 |
| 单独安装管理器 | **不可** | 同上（最多 10 min 等启动） |
| 识别/只读探测 | 不可中断，但只读、无副作用 | — |

### 6.2 关闭窗口（X 按钮 / Alt+F4）

- `FormClosing`：如果允许关闭/未启用托盘 → 放行；否则：
  - `CloseReason.WindowsShutDown` → 置 `trayExitRequested=true`、停设备定时器，**不取消任务**，放行系统关机。
  - 存在待安装的云端更新包 → `Cancel=true`，异步走托盘退出流程。
  - `CloseReason.UserClosing` → `Cancel=true` 并**隐藏到托盘**（`Hide()`、`ShowInTaskbar=false`）；任务继续跑。
  - 其它原因 → `Cancel=true` 并异步走托盘退出流程。
- Root 执行期间关窗 = 隐藏，不会中断刷写；再次从托盘「显示主窗口」恢复。

### 6.3 托盘退出（`h()`）

1. 已退出中 → return false。
2. `(busy || foregroundOperation) && desktopCancel==null` → 弹 `退出程序` MessageBox：
   `当前设备或校验步骤尚未结束，请保持程序和 USB 连接。\r\n步骤完成后，再从托盘选择“退出”。`，并显示主窗、放弃退出。
3. 置 `trayExitRequested=true`、停设备定时器、关自动投屏、禁用窗体与托盘退出项；`phase = 正在退出：取消后台任务并等待文件释放…`。
4. 取消所有可取消令牌（root/下载/解压/传输/公告），等待 `H()`（忙/资源任务/轮询/识别/云检查/NDM 等）全部落空，最多 `trayWorkerWaitMilliseconds`；超时 → 异常 `后台任务尚未停止，已保留程序。\r\n请等待当前任务结束，或在下载器中停止下载后，再选择托盘“退出”。`
5. `phase = 正在退出：释放本软件的辅助进程…`；释放辅助进程失败 → `部分辅助进程仍占用软件文件，程序暂未退出。\r\n请查看运行日志中的占用提示，处理后再从托盘选择“退出”。`
6. 仍忙 → `仍有后台任务未结束，程序暂未退出。请等待完成后重试。`
7. 成功 → 允许关闭并 `Close()`；异常 → 回滚退出标志、恢复窗体/定时器/自动投屏、`phase=退出未完成；程序保留，请查看日志后重试。`、弹提示、显示主窗、刷新 UI。

### 6.4 工作目录与临时镜像的保留/清理（断点与诊断）

- 每次执行都在 `<盘>\Y700FlashWork\<时间戳>_root_<8hex>`（五代加 `_gen5_root_`）建目录并写 `.y700-session.json`（schema/version/目录），用于安全清理与识别归属。
- 只有**全部满足**才自动清理生成的大镜像：
  `ImagesVerified && SystemRequested && AndroidBootConfirmed && (!HasManager || ManagerInstalled)`；清理后写 `session_cleanup.json` 并日志 `操作成功，自动清理 <N> 个临时镜像（逻辑大小 <GiB>）；日志、XML、识别计划和小型核验记录已保留。硬链接逻辑大小不等于释放空间。`
- 任一条件不满足（失败/取消/未装管理器）→ **保留**全部文件（含镜像、日志、XML、计划），并在日志中说明原因：
  - `刷写结果不受影响；自动清理未完成，保留相关文件：<原因>`
  - 典型原因：`缺少本版工作目录标记，保留文件`、`工作目录标记不匹配，保留文件`、`日志文件暂不可写` 等。
- 清理只删白名单文件名（`root_*.bin`、`compat_*.img`、`root_verify_*.img`、`dynamic-*.bin`、`image_NNN.bin`、`loader.melf` 等），日志/XML/JSON 一律保留。
- 「导出诊断包」（运行日志页）可在 `latestOperationResult.completed` 后导出脱敏 ZIP；Root 执行中禁用（文案 `当前操作结束后可导出，避免诊断内容在写入中发生变化。`）。

### 6.5 其它保护

- 设备会话绑定 `aK`：操作期间所有设备枚举/命令被过滤到目标设备；这样即使轮询继续也不会误操作第二台设备。
- 端口/设备漂移检测：每个 fh_loader 命令前比对 9008 端口/实例/USB 位置，变化即抛异常停止（§5.7）。
- 互斥标记：存在可取消任务或前台操作时创建命名互斥 `Global\Y700RemoteBusy_AE257F2C`（仅创建/释放，用于跨进程感知）。
- 操作期间冻结 ADB 监视（`holdMonitorAdb`），避免轮询与安装管理器抢设备；进入 Android 阶段由 `androidWait` 放开工具按钮。

---

## 7. Qt 移植对照与实现要点

### 7.1 数据字典：机型（`Bd`）

| Id | Name（下拉显示） | Prefix | Available | ResourceStatus（不可用/可用提示） |
|---|---|---|---|---|
| `y700_1` | Y700 一代 | TB9707 | false | 缺少本机型已核验的引导、免解 ABL 和内核适配资源，暂不能执行免解 Root。 |
| `y700_2` | Y700 二代 | TB320 | false | 同上 |
| `y700_3` | Y700 三代 · TB321 | TB321 | false | 同上 |
| `y700_4` | Y700 四代 · TB322 | TB322 | true | 已内置引导、ABL 与修补工具；执行前核验实际内核及启动签名。 |
| `y700_5` | Y700 五代 · TB323FU | TB323 | true | 已内置双版本多镜像引导和 efisp；运行前核验 android16-6.12 / 4 KiB 与实际启动链。 |
| `y700_5g` | Y700 无极 · TB324ZC | TB324 | true | 已内置无极专用引导、ABL 和 EFI；执行前核验 TB324ZC、内核与启动链。 |

机型识别：设备属性 `ro.boot.product.hardware.sku` / `ro.boot.hardware.sku` / `ro.product.vendor.model` / `ro.product.odm.model` 按 Prefix 正则 `(?<![A-Z0-9])<PREFIX>[A-Z]{1,3}(?![A-Z0-9])` 匹配唯一机型；匹配不到再按身份（`aL`）猜；四代需要 `TB322FC` 身份或 OS4 指纹。

### 7.2 数据字典：槽位（`Bp`）

| Id | 下拉文本 | 写入目标 | 启动槽含义 |
|---|---|---|---|
| `a` | `A 槽` | `[a]` | 启动 A |
| `b` | `B 槽` | `[b]` | 启动 B |
| `ab` | `双槽 A + B` | `[a,b]` | 保留当前启动槽（`Slots.A(plan.Slot)` 返回实机当前槽） |

`Slots.a(current)`（是否需要处理另一槽的启动链）用于双槽时的校验与写入集合。

### 7.3 控件映射建议（WinForms → Qt6）

| WinForms | Qt6 |
|---|---|
| 自定义按钮 `P`（圆角/Glyph/Primary） | `QPushButton` + QSS（`border-radius:4px`、`background` 按状态）+ `QIcon`；图标用矢量/字符图标 |
| ComboBox（DropDownList） | `QComboBox`（`setEditable(false)`） |
| 包装面板 `p`（白底、内边距 12、聚焦描边） | `QFrame` + QSS（`background:#fff;border:1px solid #E2E5EA;border-radius:3px`） |
| 分组卡片 `A.s` | `QGroupBox`（`title` 用 `QSS::title` 或自绘浮起标题）+ `QFrame` 圆角边框 |
| `phase` Label | `QLabel`（单行、垂直居中、`QFontMetrics::elidedText` 省略，宽度占满状态条剩余空间） |
| `toolboxPercent` | `QLabel`（右对齐、12pt 粗、`#0752CD`） |
| 自定义 `q` 进度条 | `QProgressBar`（0–100，`textVisible=false`，14px 高） |
| 主窗 | `QMainWindow`，`resize(1260,850)`，`setMinimumSize(960,700)` |
| 托盘 | `QSystemTrayIcon` + `QMenu`（显示主窗口 / 退出） |
| 按钮忙碌文案 | 直接 `setText()` 切换，无需动画 |

### 7.4 实现要点 / 坑

1. **两次「识别」不要混淆**：进入页面/轮询的识别（只读、3 s 节拍、60 s 过期）与点击一键后的「方案读取」（`rootAutoReading`）是两套标志位，UI 文案不同（`正在识别…` vs `正在自动识别…`）。
2. **确认框只弹一次**：一键流程的 9008 确认被源码硬编码为 true；不要在 Qt 里再补一个「将重启到 9008」的确认，否则与源行为不一致。
3. **恢复原版要禁用槽位与安装管理器**，并且按钮文案/提示/结果 kind 全切换；不要复用「一键 Root」的确认文案。
4. **进度条会归零**：每个 `status` 先归零；不要把进度做成全局加权。
5. **操作结束跳页**：`b("log")` 是强行为；Qt 侧应在操作收尾后切到「运行日志」并滚动到结果卡片。
6. **关窗=隐藏**：默认 `closeEvent` 要 `ignore()` 并 `hide()`；只有托盘「退出」且通过 §6.3 检查后才真正退出。任务进行中托盘退出必须提示并放弃。
7. **不可取消**：刷写阶段取消按钮必须禁用（否则会让用户误以为能中断写分区）。
8. **BL 锁**：源实现没有任何锁状态检查；不要自行加「BL 未解锁」拦截（§3.6）。
9. **文案精确性**：错误提示是用户排障唯一线索，不要改写（尤其带「未请求进入9008」「已停止写入」的句子），KunClient 里建议原样保留成常量表。
10. 「安装管理器」按钮的 tooltip 依赖自身 Enabled 状态（可用/不可用两套文案），每次刷新可用性后都要重设 tooltip。
11. `rootAutoHint` 折叠会改变外层行高（230↔178）；Qt 用 `setVisible` + `QSpacerItem` 或重算固定高度实现，避免跳动。
12. 状态条取消按钮点击后会先跳到「下载与解压」页（源实现的克隆按钮行为）；Qt 若不移植该跳转，至少保证取消只影响可取消任务。

---

## 8. 源码索引（便于复核 / 逐条对照）

### 8.1 `A/D.cs`（主窗体，混淆名 → 语义）

| 行 | 成员 | 语义 |
|---|---|---|
| 3006–3436 | `d()` | 构建主窗口外壳（导航、页头、页容器、状态条、页面注册） |
| 3119 / 3287–3305 / 3374 | — | Root 页注册：`A("root","Root 更新","Root 更新","选择 Root 方案或恢复原包初始状态","root",control4,…)` |
| 3383–3421 | — | 全局状态条（phase / percent / 取消克隆 / progress） |
| 4514–4554 | `K()` | 「设备选择」 |
| 4556–4589 | `k()` | 刷新目标设备下拉 |
| 4619–4634 | `c(bool)` | 设备会话（多台/未选异常） |
| 4636–4665 | `A(Func<Task>,bool)` | 卡密 + 设备会话包裹；`ak` 异常写 phase/notice |
| 4723–4833 | `n()` | 「自动免解 BL Root」控件构造 |
| 4834–4877 | `O()` | Root 页启用/禁用 + 全部动态文案（**权威**） |
| 4878–4951 | `o()` | 一键免解 Root：读事实 → `Ba.A` → 执行 |
| 4952–4981 | `A(aW)` | 恢复资源可用性检查/下载/导入选择 |
| 4982–5038 | `P()` | 一键恢复原版：读事实 → `Bc.A` → 执行 |
| 5039–5135 | `p()/Q()` | 「安装管理器」入口与执行 |
| 5136–5139 | `a(Ba)` | 一键 Root 确认框（精确文案） |
| 5141–5243 | `B(Ba)` | 动态 Root 执行（Bj 包装、状态映射、收尾） |
| 5471–5474 | `a(aW)` | 恢复原版确认框 |
| 5481–5607 | `A(aW,Bc)` | 恢复/更新执行（aX 包装、阶段与收尾） |
| 5941–5984 | `V()` | 「设备与兼容方案」 |
| 5986–6054 | `A(aH)/a(aH)/B(aH)` | 设备 key、不可识别原因、设备变化处理 |
| 6056–6128 | `v()` | 刷新识别按钮/详情文本/刷机页可用性 |
| 6235–6325 | `X()/x()/b(aH)` | 进入页面/设备变化的自动识别 |
| 6349–6410 | `A(Bx)/y()/z()` | 云端检查与阻塞 |
| 6412–6442 | `Z()` | 统一闸门（卡密/公告/云/忙） |
| 6871–6900 | `f(string)/a(string,string,bool)` | 简化日志/操作入口 |
| 7030–7410 | `B(TableLayoutPanel)…/aF()` | 运行日志页、结果卡片（6 步状态、导出、确认 Root 状态） |
| 7427–7516 | `A(bl,key)/a(bl)` | 结果卡片渲染 |
| 7555–7608 | `A(kind,title,firmware,profile)/b(bl)` | 操作记录创建与刷新 |
| 7610–7662 | `A(Exception,bool)` / `h(string)` | 结果落盘、日志文件名 |
| 7664–7728 | `A(Exception,bool,Action,bool)` | 操作收尾：复位忙态/按钮/刷新/切日志页 |
| 7755–7777 | `A(bl,aW,c,bool)` / `A(bl,aW)` | 管理器步骤状态、刷后只读 Root 探测 |
| 3821–3857 | `A(object,FormClosingEventArgs)` | 关窗 → 托盘/退出 |
| 3902–3991 | `h()` | 托盘退出流程 |
| 2709–2752 | `A(bool)/b()` | 卡密校验与禁用 |
| 3154–3158 / 4087–4090 | `rootEdl` | 「整包刷机」页 `优先通过 root 进入 9008` 复选框：文案/字体/默认勾选（最终父容器是 9008 工具分组） |
| 4168–4199 | `b(bool)` | 全局忙 UI |
| 7097–7115 | `ae()` | 状态条/取消按钮刷新 |

### 8.2 执行器 / 安装器 / 数据

| 文件 | 关键成员 | 说明 |
|---|---|---|
| `B/BJ.cs` | `BJ`（20–250，静态构建器） | 镜像修补、AVB 重签、动态签名（测试密钥） |
| `B/BJ.cs` | `Bj`（252+，执行器） | 字段 750–770；`A(Ba,…)` 825（四代）、`a(Ba,…)` 1118（五代）、`B(Ba,…)` 1351（无极）；`status/log/progress` 回调 |
| `A/C.cs` | `c` 类（24+） | ADB 管理器安装器：`A(string,string,string)` 687（单独安装）、`A(Ba,string)` 676（一键）、`A(aW,…)` 701（主实现）、`A(aW,bool,bool)` 655 |
| `C/Cd.cs` | `Cd` | 进程执行器（adb/fh_loader），日志 `执行：…`、超时杀进程 |
| `A/aX.cs` | `aX` | 恢复/旧手动更新引擎；字段 300–314；`A(aW,bool,string,string,bool)` 361；恢复确认 870；阶段 891–934 |
| `A/aW.cs` | `aW` / `aw` | Root profile（`ReplacementQuestion`、`HasManager`）；`root_profiles.json` 读取/校验 |
| `A/aH.cs` | `aH` | 设备状态文本（§1.4.5 的来源） |
| `A/aL.cs` | `aL` | 设备身份（`Supported/OtherLenovoModel/HyperOsHint/Display`） |
| `A/aG.cs` | `aG` | 进入 9008（su/普通 ADB、确认、等待） |
| `A/aR.cs` | `ar` | 等 9008 COM 就绪（阶段文案） |
| `A/aS.cs` / `A/aV.cs` | `aS` / `av` | Firehose 会话、misc 启动 Android |
| `A/aT.cs` | `at` | 工具退出码/输出校验（失败文案） |
| `A/aB.cs` | `aB` | 工作目录标记与临时镜像清理（§6.4） |
| `A/H.cs` | `H` | 卡密在线校验（`StatusText/Message/Valid`） |
| `B/BE.cs` | `BE` | 机型表、机型识别、选择校验（§3.2 文案） |
| `B/BD.cs` | `Bd` / `BD.A` | 机型数据 + 恢复后启动确认（10 分钟、错误文案） |
| `B/BP.cs` | `Bp` | 槽位 |
| `B/BA.cs` | `Ba` | 动态 Root 方案（`Slots/Profile/Slot/IsWuji/IsGen5/StockSigning/RequiresHyperOs4Proof`、`A(cmd)` 复检） |
| `B/BC.cs` | `Bc` | 恢复方案（`Slot/SystemName/ModelId`、复检） |
| `B/BU.cs` | `BU`/`Bu` | Root 匹配结果与摘要（§1.4.4 文案） |
| `B/BB.cs` | `BB` | 管理器下拉项（Package/Name/Restore） |
| `B/BG.cs` | `BG` | 内置动态 profile 与 APK 路径/版本；`BG.A()` 自检 |
| `B/BT.cs` | `BT` | 设备事实（fingerprint/kernel/properties/managers） |
| `B/BN.cs` | `bN` | 结果步骤状态映射与「下一步」文案（§5.6） |
| `B/BK.cs` | `bk` 枚举 | 步骤状态 |
| `B/BL.cs` | `bl` | 操作记录结构 |
| `A/P.cs` | `P` | 按钮绘制（圆角/Glyph/Primary） |
| `A/S.cs` | `s` | 分组卡片绘制 |
| `A/M.cs` | `m` | 颜色常量（Ink/Muted/Accent） |
| `A/Y.cs` | `y` | 单阶段字节进度（封顶 99） |

### 8.3 内嵌数据文件（`tmp/y700-decomp/`，移植时随程序打包）

| 文件 | 用途 |
|---|---|
| `root_profiles.json` | 50 个 Root/恢复 profile（含 `restore_official_1.5.10.358/.259/.229/.117/.063`、`restore_coloros6`、`restore_hyperos4v1` 等），字段：`id/label/version_name/version_code/package_name/apk_path/{boot,init,vbmeta,abl}_path/system_id/mode/restore_original/files[]` |
| `dynamic_root_tools.json` | `bin/dynamic-root` 内置工具与 APK 的长度+SHA256 清单 |
| `root_layout.bin` / `rom_manifest.json` | 四代分区布局与随包文件清单 |
| `root_system358.json` / `root_system259.json` / `root_hyperos4.json` / `gen5_resources.json` / `wuji_resources.json` / `dynamic_restore.json` / `dynamic_root_tools.json` | 分机型引导/资源/核验定义 |

---

## 附录 A：需求条目 → 本文位置

| 需求 | 位置 |
|---|---|
| 1 控件清单/布局/选项来源/默认值/启用条件/tooltip | §1.2–§1.5、§1.3 各表、§1.4 |
| 2 交互流程（进入→识别→选择→确认→执行→成功失败→安装管理器→恢复分支） | §2（含 §2.3.3 确认框、§2.5 时序、§2.6 差异） |
| 3 前置检查与拒绝条件、提示文案、BL 锁说明 | §3（§3.6 为 BL 结论） |
| 4 管理器安装细节（命令/进程/APK 路径/包名/等待启动/成功判据/失败文案） | §4 |
| 5 与 BJ/Bj 字段契约 + `phase.Text` 全量 | §5（§5.4 全表） |
| 6 断点/取消/关窗/托盘退出保护 | §6 |
| 「精确到能画 Qt 界面」 | §7（映射 + 坑） + §8（源码索引） |
