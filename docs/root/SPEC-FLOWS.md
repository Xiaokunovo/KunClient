# Y700Remote「一键免解 Root」流程逆向移植规范

> 目标：把 Y700Remote cold v3.2.3（.NET / C#，已用 ilspycmd 反编译到 `tmp\y700-decomp-clean`）中
> **一键免解 Root（现场动态 Root）** 的三代实现，逆向成可直接照着写 C++ 的精确规范。
> 本文只描述**现有实现的行为**（含它的错误文案、顺序、校验口径），不做"优化设计"；凡与直觉不同之处
> 都标注为「坑」，并在第 9 章汇总。

---

## 0. 来源、范围与术语

### 0.1 逆向来源

| 项 | 位置 |
|---|---|
| 反编译源码（类/方法名被混淆，字符串字面量已还原） | `E:\flashtool\tmp\y700-decomp-clean\` |
| 原始安装目录（资源实体） | `C:\Program Files\Y700Remote\` |
| 动态 Root 计划构建器 | `B\BJ.cs` 的 `class BJ`（约 1673 行的前 252 行） |
| 动态 Root 执行器（三代） | `B\BJ.cs` 的 `class Bj`（四代 `A()` / 五代 `a()` / 无极 `B()`） |
| 启动镜像 / AVB / CPIO / gzip / LZ4 修补 | `B\BH.cs`（`BH`）、`B\BG.cs`（`BG`、`Bg`） |
| 槽位切换 / GPT | `B\BP.cs`（`BP`、`Bp`）、`A\b.cs`（`A.B` 区域与 GPT 解析） |
| 机型判定 / 前置校验 | `B\BA.cs`（`Ba`）、`B\BB.cs`（`Bb`）、`B\BC.cs`（`BC`/`Bc`）、`B\BK.cs`（`BK`/`Bk`）、`B\BN.cs`（`BN`）、`B\BL.cs`（`BL`）、`B\BM.cs`（`Bm`/`BM`） |
| EDL 命令封装 | `C\Cd.cs`（`Cd`）、`A\aG.cs`（`aG` 进 9008）、`A\aS.cs`（`aS` 四代 loader）、`A\aT.cs`（`aT` 握手重试、`at` 输出校验）、`A\aR.cs`（`ar` 等待端口）、`A\aV.cs`（`av` misc/重启、`aV` LUN0 容量） |
| 管理器安装 | `A\C.cs` 的 `class c`（`A.c`，注意与命名空间 `A` 的接口 `A.C` 区分） |
| 会话目录 / 自动清理 | `A\aB.cs`（`aB`） |
| UI 编排 | `A\D.cs`（四代 `B(Ba)`、prebuilt `A(aW,Bc)` 等） |

### 0.2 关键混淆名 → 语义对照

| 混淆名 | 语义 |
|---|---|
| `BJ` | "动态 Root 计划构建器"：输入现场提取的分区镜像 + 管理器 profile，输出待写分区镜像与哈希 |
| `Bj` | "动态 Root 执行器"：跑三代完整流程，持有 `Stage/ImagesWritten/...` 等状态 |
| `Ba` | 一次动态 Root 的**计划**：机型、profile、槽位选择、原系统签名信息 |
| `Bp` | 槽位选择器：`Id ∈ {"a","b","ab"}`，`Targets` 派生 |
| `Bb` | 四代「原系统签名」信息（stock signing）：firmware 版本 + `Legacy` 标志 |
| `BT` | ADB 侧设备事实（serial/fingerprint/build/kernel/Identity/props/managers） |
| `aL` | ADB 属性解析结果（Reported/Supported/OtherLenovoModel/HyperOsHint/Mode/BootCompleted） |
| `Bd`/`BE` | 机型表与匹配（y700_4 = TB322FC，y700_5 = TB323FU，y700_5g = TB324ZC） |
| `aW` | Root「管理器/profile」描述（包名、mode=LKM/APatch、apk/ko/init 路径、system_id、files） |
| `A.B` | 一个 GPT 分区区域：`Name/Lun/Start/Count/Attributes`，`Key = "Lun:Name"` |
| `Bg` | AVB vbmeta 解析/重签器（Header/Auth/Aux/Tail） |
| `Bo` | AVB 验签（公钥哈希 + RSA 验证） |
| `BP` | 槽位切换/写入前 GPT 复核 |
| `bl`/`bk`/`bN` | 操作报告与步骤状态枚举、报告状态填写器 |
| `y`/`Y` | 按文件长度采样的进度条 |

### 0.3 三代一览

| 维度 | 四代 TB322FC（`y700_4`） | 五代 TB323FU（`y700_5`） | 无极 TB324ZC（`y700_5g`） |
|---|---|---|---|
| 方案 | 现场动态 Root：读分区 → 内核/ramdisk 修补 → AVB 重签 → 写回 | LKM：读 `init_boot` → 改 ramdisk → 写 `efisp` + `init_boot` | ABL + `efisp` + `init_boot` |
| 写入分区（每目标槽） | `boot`, `init_boot`, `vbmeta`,（非 legacy 时）`abl` | `efisp` + `init_boot` | `abl`, `efisp`, `init_boot` |
| 引导资源 | `bin\loader.melf`（Sahara id 13） | `bin\gen5-root\<ver>\*` 8 镜像（双版本降档） | `bin\wuji-root\*` 8 镜像（单版本） |
| EDL 工具 | `bin\fh_loader.exe`, `bin\QSaharaServer.exe` | `bin\gen5-root\tools\{fh_loader,QSaharaServer}.exe` | `bin\wuji-root\tools\{fh_loader,QSaharaServer}.exe` |
| 修补核心 | kptools 内核补丁（APatch）/ LKM init_boot + AVB 重签 | LKM init_boot（去 AVB footer） | LKM init_boot（去 AVB footer）+ 固定 `abl.img` |
| 管理器 | KernelSU / SukiSU / APatch | 仅 KernelSU / SukiSU | 仅 KernelSU / SukiSU |
| Stage 目录名 | `<ts>_root_<guid8>` | `<ts>_gen5_root_<guid8>` | `<ts>_root_<guid8>` |

---

## 1. 通用执行框架（三代共用，先读完这章再看各代）

### 1.1 全局路径约定

- `Base` = `Y700Remote.exe` 所在目录（被写入 `A.b.Base`，进程内全局）。
  C++ 移植时等价于 `QCoreApplication::applicationDirPath()`。
- `BG.Folder` = `<Base>\bin\dynamic-root`（四代动态 Root 工具目录，路径拼接前有防穿越校验：
  文件名不得含 `/`、`\`、`:`、`..`）。
- `BL.Folder` = `<Base>\bin\gen5-root`；`Bm.Folder` = `<Base>\bin\wuji-root`。
- `Stage` = 本次会话工作目录（见 1.3）。
- adb = `<Base>\bin\adb.exe`；fastboot = `<Base>\bin\fastboot.exe`（动态 Root 不用 fastboot）。
- 资源清单（见第 5 章）是**内嵌 .NET resource**，同时以同名 JSON 存在于 `<Base>\`，两边内容一致。

### 1.2 动态 Root 的调用链（UI 侧契约的根）

```
UI（自动 Root 页）
  → BT facts = BT.a(command, serialOrNull)          // ADB 侧事实（1.9）
  → Ba plan = Ba.A(facts, managerPackage, aw.A(), selectedModelId, selectedSlots)
       ├─ BE.A(facts, modelId)                      // 机型/资源可用性（6.2）
       ├─ 分支校验（四代内核白名单 / 五代 page_size / 无极…）
       └─ new Bp(selectedSlots)                     // "a" | "b" | "ab"
  → Bj bj = new Bj(command, manifest, ae.A /*9008 probe*/, wait=Sleep(2000),
                   log, status, progress, confirm, androidWait);
  → try { bj.A(plan, preferRoot, Base); }           // ← preferRoot = UI 的「用 root 权限重启」勾选
    finally {
        sessionPath = bj.Stage;
        bN.A(operation, plan.Profile,
             bj.WritesStarted, bj.ImagesWritten, bj.ImagesVerified,
             bj.SystemRequested, bj.AndroidBootConfirmed,
             bj.ManagerInstalled, bj.InstalledManagerSerial, ex != null);   // 写报告
        if (bj.ImagesWritten) operation.A("write", Passed, "现场生成的镜像已写入 " + bj.WrittenSlots + "；不使用预制 Root 包。");
    }
  → 退出后（无论成败）按条件自动清理：aB.A(bj.Stage, cond, log)   // 1.10
```

`Bj` 的构造回调含义：

| 参数 | 类型 | 语义 |
|---|---|---|
| `command` | `A.C` | 进程执行器（`Cd`：带日志 + 进度解析） |
| `manifest` | `A.a` | 程序包清单（`rom_manifest.json`），`A.b.a(manifest)` 校验随包程序文件 |
| `probe` | `Func<List<aE>>` | 9008 设备枚举回调（SetupAPI，见 1.7） |
| `wait` | `Action` | 等待一拍：`Thread.Sleep(2000)` |
| `log` | `Action<string>` | 逐行日志 |
| `status` | `Action<string>` | 阶段文案（UI 顶部 phase） |
| `progress` | `Action<int>` | 0–100 |
| `confirm` | `Func<string,bool>` | 弹窗确认（进 9008、卸载重装管理器等） |
| `androidWait` | `Action` | 进入"等待系统启动"前的一次性提示/等待（可空） |

三代入口：`Bj.A(Ba,bool,string,string=null)` 内部按机型分派：
`plan.IsWuji → B(...)`；`plan.IsGen5 → a(...)`；否则四代 `A(...)`。
其中第 3 个参数是"用于推断工作盘符的路径"（传 `Base`），第 4 个参数是 `Stage` 覆盖（动态 Root 传 `null`）。

### 1.3 Stage 工作目录（三代统一规则）

创建时机：**进入 9008 之前**。

1. `DriveInfo drive = DriveInfo(Path.GetPathRoot(basePath))`；
   要求 `drive.DriveFormat == "NTFS"` 且 `drive.AvailableFreeSpace >= 3221225472`（3 GiB）。
   否则抛：`"现场修补工作磁盘需要 NTFS 和至少 3 GiB 空闲"`（五代/无极文案为
   `"现场修补需要 NTFS 与至少 3 GiB 空闲。"`）。
2. `Stage = <stageOverride> ?? Path.Combine(drive.RootDirectory.FullName, "Y700FlashWork", <name>)`，
   `<name>` = `yyyyMMdd_HHmmss` + 后缀 + `_` + `Guid.NewGuid().ToString("N").Substring(0,8)`：

   | 代 | 后缀 |
   |---|---|
   | 四代 | `_root_` |
   | 五代 | `_gen5_root_` |
   | 无极 | `_root_` |
3. `Directory.CreateDirectory(Stage)`。
4. `aB.a(Stage)`：写会话标记 `.y700-session.json`（UTF-8 无 BOM）：
   `{"schema":1,"version":"2.9.21","directory":"<Stage 全路径>"}`。
   **没有这个标记目录不会被自动清理**（见 1.10）。
5. 四代额外 `File.Copy(<Base>\loader.melf, Stage\loader.melf)`。

会话目录名会被清理逻辑用正则校验：
`^\d{8}_\d{6}_(?:(?:package|root|root259|gen5_root)_)?[a-f0-9]{8}$`（忽略大小写）。

### 1.4 EDL 进程命令模板

#### 1.4.1 fh_loader（所有读写/槽位/重启命令）

四代（exe = `<Base>\bin\fh_loader.exe`）：

```
fh_loader.exe --port=\\.\COM<n> --memoryname=ufs --zlpawarehost=1 --noprompt --showpercentagecomplete \
              --search_path=<Stage> <args...>
```

五代（exe = `<Base>\bin\gen5-root\tools\fh_loader.exe`）与无极（exe = `<Base>\bin\wuji-root\tools\fh_loader.exe`）
参数串相同（`--search_path=<Stage>`），只是 exe 与 Stage 不同。工作目录一律 `Stage`。

`<args>` 取值：

| 用途 | args | 默认超时（秒） |
|---|---|---|
| 写分区 | `--sendxml=<xml>` | 1800 |
| 读分区（回读） | `--sendxml=<xml> --convertprogram2read` | 1800 |
| 读/写 GPT（槽位准备/确认） | 同上两种 | 120 |
| 设活动启动 LUN | `--setactivepartition=<1 或 2>` | 120 |
| 重启 | `--reset` | 120 |
| Firehose 探测（nop ping） | `--noreset --skipstorageinit --sendxml=<probe>.xml` | 25 |

注意：
- 只有**探测**命令带 `--noreset --skipstorageinit`；真正的读写命令**都不带**，避免改变设备状态语义。
- 参数中路径含空格时用 `A.b.A(path)` 加引号：拒绝 `"`、`\n`、`\r`，返回 `"<path>"`（内部 `\"` 转义为 `\\"`）。
- 每次调用前都做端口一致性守卫（见 1.7），不一致立即抛异常，不发命令。

#### 1.4.2 QSaharaServer（引导传输）

四代（exe = `<Base>\bin\QSaharaServer.exe`），工作目录 = Stage：

```
QSaharaServer.exe -p \\.\COM<n> -s 13:loader.melf -t 30
```

失败/会话未建立时的唯一一次重试追加 `-k -i`（`-k -i` 原样保留，语义视工具版本而定）：

```
QSaharaServer.exe -p \\.\COM<n> -s 13:loader.melf -t 30 -k -i
```

五代（exe = `<Base>\bin\gen5-root\tools\QSaharaServer.exe`），工作目录 = `<Stage>\loader_<version>`：

```
QSaharaServer.exe -p \\.\COM<n> -s 36:multi_image_qti.mbn -s 37:multi_image.mbn -s 21:xbl_sc.elf \
  -s 60:signed_firmware_soc_view.elf -s 59:sequencer_ram.elf -s 61:tme_config.elf \
  -s 13:prog_firehose_ddr.elf -s 38:xbl_config_devprg.elf -t 30 [-k -i]
```

（路径以 XML 的 `image_path` 解析后拼成绝对路径；参数顺序固定为 XML 中 `<image>` 出现顺序，
即 image_id 36,37,21,60,59,61,13,38。）
成功判据：输出**必须**包含 `Successfully uploaded all images`，否则抛
`"未返回全部引导镜像完成标记。"`。

无极（exe = `<Base>\bin\wuji-root\tools\QSaharaServer.exe`），工作目录 = `<Stage>\wuji_loader`：

```
QSaharaServer.exe -p \\.\COM<n> -s 36:multi_image_qti.mbn -s 37:multi_image.mbn -s 21:xbl_sc.elf \
  -s 60:signed_firmware_soc_view.elf -s 59:sequencer_ram.elf -s 61:tme_config.elf \
  -s 13:prog_firehose_ddr.elf -s 38:xbl_config_devprg.elf -t 30 [-k -i]
```

成功判据同上；文案 `"多镜像完成标记缺失。"`。
四代**不校验** Saharar 成功标记（只校验退出码/ERROR，见 1.6），失败仅记日志后继续探测 Firehose。

#### 1.4.3 adb

全部使用 `-s <serial>` 限定：

```
adb -s <serial> devices -l
adb -s <serial> shell getprop                          // 识别
adb -s <serial> shell uname -r
adb -s <serial> shell getconf PAGE_SIZE                // 仅五代/无极，写入 props["coldtool.kernel.page_size"]
adb -s <serial> shell command -v su                    // preferRoot 探测
adb -s <serial> shell su -c 'id'                       // 必须含 uid=0
adb -s <serial> shell su -c 'reboot edl' | reboot edl
adb -s <serial> shell getprop sys.boot_completed
adb -s <serial> shell getprop ro.boot.slot_suffix
adb -s <serial> install -r "<apk>"                     // 180s
adb -s <serial> uninstall <pkg>
adb -s <serial> shell dumpsys package <pkg>
adb -s <serial> shell monkey -p <pkg> -c android.intent.category.LAUNCHER 1
```

adb 命令允许非 0 退出码（由调用方解析输出判断），因此走 `A.C.A(..., allowFailure=true)`。

### 1.5 XML 模板（fh_loader program XML）

统一由 `A.b.A(A.B region, string filename)` 生成：

```xml
<?xml version="1.0" encoding="UTF-8"?>
<data>
  <program SECTOR_SIZE_IN_BYTES="4096" file_sector_offset="0" filename="<filename>"
           label="<region.Name>" num_partition_sectors="<region.Count>"
           physical_partition_number="<region.Lun>" start_sector="<region.Start>"
           sparse="false" />
  ...
</data>
```

- 属性集**恰好 8 个**，属性顺序不参与校验（写 XML 时按上述顺序即可）。
- `filename` 是相对 Stage 的文件名（不是绝对路径）；`label` 必须等于 GPT 分区名（含 `_a`/`_b` 后缀）。
- GPT 描述区域约定：`Name="gpt<lun>"`、`Lun=<lun>`、`Start=0`、`Count=6`（读 6 扇区 = 24576 字节）。
- `nop` 探测 XML：`<data><nop value="ping" /></data>`。

槽位切换专用区域（BP）：

| 用途 | Name | Start | Count | 落盘文件名 |
|---|---|---|---|---|
| 主 GPT | `slot_primary_<lun>` | 1 | 5 | `slot_primary_request_<lun>.bin` / `slot_primary_verify_<lun>.bin` |
| 备 GPT | `slot_backup_<lun>` | `<lastLba-4>` | 5 | `slot_backup_request_<lun>.bin` / `slot_backup_verify_<lun>.bin` |
| 当前核对（6 LUN 全量） | `gpt<lun>` | 0 | 6 | `slot_current_<lun>.bin` |

misc 控制区域（av）：`Name="misc"`, `Lun=0`, `Start=<misc.Start>`, `Count=1`。

### 1.6 进程执行与输出校验口径（**必须逐条实现，否则会漏判刷写失败**）

`Cd.A(exe, args, cwd, timeoutSeconds, allowFailure=false, progress)`：

1. `WorkingDirectory=cwd`，`UseShellExecute=false`，`CreateNoWindow=true`，同时重定向 stdout/stderr；
2. 每行输出：追加到输出缓冲 + 调 `log()`；若匹配 `(?:PercentComplete|percentage|percent).*?([0-9]{1,3})(?:\.[0-9]+)?`
   → 进度取 0..99（`hasProgress=true`）；
3. `WaitForExit(timeout*1000)` 超时 → kill → 抛
   `"工具等待超时，已停止流程。刷写若已开始，保持 9008 连接，不要直接重启。"`；
4. 成功退出后（无 trace 回调时）调用 `at.A(exe, exitCode, output, allowFailure)` 校验：
   - `allowFailure=true` → **跳过所有校验**；
   - 否则 `exitCode != 0` → 抛 `@as` 异常（带 `Executable/ExitCode/Output`，消息 =
     `"<exe 文件名> 执行失败或未返回完整成功标记（退出码 N），后续写入和重启已停止；请保留连接并查看日志。"`；
   - 任一行匹配 `\bERROR\b|value\s*=\s*["']NAK["']|Download Fail`（忽略大小写）→ 抛**同一类** `@as`；
     例外：当 exe 是 `fh_loader.exe` 且该行**精确等于**
     `INFO: TARGET SAID: 'ERROR: Trying to free an already freed buffer 0'` 时**不算错误**；
   - 当 exe 是 `fh_loader.exe` 时，输出中必须至少有 1 行**精确匹配**
     `^[时间戳]?(?:INFO:\s*)?\{All Finished Successfully\}\s*$`，否则抛 `@as`；
   - ⚠️ `QSaharaServer.exe`/`adb.exe` 等不做"完成标记"要求，只看退出码/ERROR。
5. 若 `hasProgress` 且非 allowFailure → 最后补报 100%。

`Cd.A(..., traceCallback)`（五代写路径使用）：把校验交给回调（`BM.A`，见 3.3），**不再**调用 `at.A`。

### 1.7 9008 设备枚举与端口守卫

`probe()` = `ae.A()`：用 SetupAPI 枚举设备，筛选 HardwareID 含 `VID_05C6&PID_9008`（忽略大小写），
得到 `aE { Name(设备描述), Port(从描述里正则 \bCOM\d+\b), Location(规范化后的 USB 位置), InstanceId }`。

`aq.A(list)`：

- 必须 `list.Count == 1` 且 `Port` 非空；否则
  - `Count > 1` → 抛 `"检测到多台 9008 设备。请核对目标设备。"`
  - `Count == 0` 或 Port 空 → 抛 `"60 秒内未检测到 05C6:9008 USB。请检查 USB 连接和当前固件是否支持 EDL 命令，必要时使用实体按键进入9008。尚未开始刷写。"`
- 返回端口字符串（如 `COM7`）。

端口守卫（每次 fh_loader 调用前）：

| 代 | 判据 | 失败文案 |
|---|---|---|
| 四代 | `aq.A(probe()) != port` | `9008 设备或端口改变，停止动态 Root` |
| 五代 | 同上 | `五代9008端口变化，停止操作。` |
| 无极 | 同上 | `无极9008端口变化，停止操作。` |

`aT` 握手守卫更严：记录 `(port, InstanceId, Location(规范化))`，每次发送前复核三者，变化即抛
`"9008目标设备、USB位置或端口变化，已停止握手恢复；未继续发送引导。"`。

### 1.8 进 9008（`aG.A`）的完整规则

签名：`aG.A(command, preferRoot, probe, wait, log, status, confirm, serial=null, gen5=false, wujiModel=null)`。

1. `list = probe()`；`Count > 1` → 抛 `"检测到多台 9008 设备。请核对目标设备。"`；
   `Count == 1`：
   - 若 `serial != null` → 抛 `"自动 Root 需要在 Android 系统中重新识别设备，当前已在9008，请使用手动选择。"`
   - 否则（动态 Root 不会走到）：直接 `ar.A(..., list)` 返回端口。
2. `status("检查 ADB 连接和设备身份…")`；`serial = aF.A(command)`：
   `adb devices -l` 输出必须恰好 1 台、状态 `device`、序列号形如 `\A[a-zA-Z0-9_.:\-]+\z`，
   否则抛 `"未检测到 ADB 设备…"` / `"检测到多台 ADB 设备…"` / `"ADB 尚未授权…"`。
3. 若 `serial != <计划里的 serial>` → 抛 `"进入9008前目标平板已改变，已停止自动 Root。"`
4. 读取身份 `aL = aL.A(command, serial, 20)`，并按代校验：
   - 无极（`wujiModel == "TB324ZC"`）：`!Bm.A(aL)`（`Reported != "TB324ZC"`）→ 抛
     `"无极设备身份变化，未请求重启。"`
   - 五代（`gen5 == true`）：`!BL.A(aL)`（`Reported != "TB323FU"`）→ 抛
     `"五代设备身份变化，未请求重启。"`
   - 四代：`aL.A()`：`OtherLenovoModel` 为真 → 抛
     `"检测到不兼容机型 <Reported>，已停止进入9008及刷写。"`
5. 探测 root 能力（仅 `preferRoot == true`）：
   `adb shell command -v su` 输出匹配 `(?m)^/[^\r\n]*\bsu\s*$` → `flag=true`。
6. 确认框（`aG` 的 confirm 回调）文案：
   `"目标设备：<serial>\n系统报告型号：<Reported 或 未知（将核验分区）>\n方式：<root reboot edl（需在管理器允许 Shell 超级用户）| 普通 adb reboot edl>"`；
   返回 false → 抛 `"已取消进入 9008，未发送重启命令。"`
   ⚠️ 动态 Root 的三代执行器传入的都是 `(string _) => true`（**不再弹窗**，因为 UI 在进入本流程前
   已经用 `ReplacementQuestion` 让用户确认过方案与槽位）；`Bj.confirm` 实际只用于管理器
   "卸载后重装"这一处（2.7 第 6 步）。
7. 若 `flag`：`status("等待 root 授权：请在平板上允许 Shell 超级用户…")`；
   `adb shell su -c 'id'`（45s）输出必须含 `\buid=0\b`，否则抛
   `"未获得 Shell 的 root 权限，未发送重启命令。请在 KSU / SukiSU 的超级用户列表允许 Shell（UID 2000），然后重试。也可取消勾选 root 选项，尝试普通 ADB。"`
8. `status("已请求进入 9008，等待 USB / COM 端口…")`；
   执行 `adb shell su -c 'reboot edl'` 或 `adb reboot edl`（30s，**允许失败**：
   失败仅记 `"重启命令返回：<msg>；继续检查 USB 是否进入 9008。"`）。
9. `ar.A(probe, wait, log, status)`：最多 30 轮、每轮 `wait()`（UI 传 2000ms → 上限约 60s）：
   - `list.Count > 1` → 抛 `"等待串口时出现多台9008设备，已停止；请核对目标设备。"`；
   - `list.Count == 1`：记录并锁定 `InstanceId + Location`，之后每轮必须一致，否则抛
     `"等待 COM 串口时9008设备身份或 USB 位置发生变化，已停止，未开始刷写。"`；
   - 有 `Port` → `status("9008 已就绪 · <port>")` 并返回；
   - 只有 USB 无 COM → 每轮 `status("9008 USB 已连接 · 等待 COM 串口就绪（i / 30）…")`；
     30 轮后仍无 COM → 抛 `"已检测到9008 USB，但等待最多60秒后仍没有 COM 串口。请安装9008驱动并刷新端口；无需重复重启。尚未开始刷写。"`

### 1.9 ADB 事实采集（`BT.a`）与身份解析（`aL.A`）

`BT.a(command, serial)`（预算 15000ms）：

1. `adb devices -l`：必须恰好 1 台且状态 `device`；序列号字符白名单；与传入 serial 不一致 → 抛。
2. `adb shell getprop`（≤512 KiB）：解析 `[key]: [value]`；重复键内容冲突 → 抛。
3. `Identity = aL.A(getprop)`；`Fingerprint = ro.build.fingerprint`；`BuildDisplay = ro.build.display.id`；
   `BuildIncremental = ro.build.version.incremental`。
4. `Identity.BootCompleted != "1"` 或 `Identity.Mode` 匹配 `recovery|sideload` → 抛
   `"Android 系统尚未完成启动，请进入系统后重新识别。"`
5. `KernelRelease = adb shell uname -r`（trim）。
6. 若 `Identity` 判定为五代/无极（`Reported` 为 TB323FU/TB324ZC），追加
   `props["coldtool.kernel.page_size"] = adb shell getconf PAGE_SIZE`。
7. `adb shell pm list packages` → 与 `KnownManagers = {me.weishu.kernelsu, com.sukisu.ultra, me.bmax.apatch, com.topjohnwu.magisk}`
   求交；对每个已装管理器 `adb shell dumpsys package <pkg>` 解析 `versionCode=(\d+)`、`versionName=(...)`。
8. `/sys/module/kernelsu` 探测（只读，仅记录 `KernelSuModulePresent`）。
9. 收尾再查 `sys.boot_completed == 1`，否则抛 `"系统启动状态在识别期间改变，请重新识别。"`

`aL.A` 解析规则（决定"这是哪台机器"）：

- 接受两种行格式：`[key]: [value]` 与 `key=value`；只保留 `PropertyKeys`（17 个，见 5.1）。
- `Supported = true` **仅当**某个属性值匹配 `(?<![A-Z0-9])TB322FC(?![A-Z0-9])`（忽略大小写）。
- 属性值中出现 `(?<![A-Z0-9])TB(?:[0-9]{3}|9707)[A-Z]{1,3}(?![A-Z0-9])` 且不是 `TB322FC`
  → `OtherLenovoModel = true`、`Reported = 该型号`、`Supported = false`。
- `HyperOsHint =` 存在非空的 `ro.mi.os.version.name` 或 `ro.miui.ui.version.name`。
- `Mode = ro.bootmode`；`BootCompleted = sys.boot_completed`。
- 特殊：若属性为空且原始传输文本 trim 后等于 `TB322FC` → `Supported=true`（`Source="transport"`）。

### 1.10 失败即停、状态位与自动清理

- **没有任何 catch-and-continue**：所有校验失败都抛异常，流程立即终止；只有两类"重试"：
  (a) QSahara/Firehose 握手重同步（1.11）；(b) 五代 loader 降档（3.2）。
- 状态位（对外契约，见第 7 章）：
  `WritesStarted`（即将/已经发起写入）、`ImagesWritten`（最后一个写入命令已返回）、
  `ImagesVerified`（全部回读 SHA 通过）、`SystemRequested`（misc 已写并 `--reset`）、
  `AndroidBootConfirmed`（ADB 已确认同一台机器 `sys.boot_completed==1`）、
  `ManagerInstalled`（APK 安装且 versionCode 校验通过）。
- 写前复核：**每一条写入前**都会重算待写文件 SHA256 与计划记录比对，不一致即抛
  `"生成镜像在核验后发生变化：<分区>"` / `"五代 init_boot 在核验后改变。"` / `"无极 init_boot 在核验后改变。"` /
  `"无极镜像在核验后发生变化，停止后续写入。"` / `"五代 efisp 在核验后改变。"`。
- 自动清理（`aB.A(Stage, cond, log)`，在 UI `finally` 调用）：
  `cond = ImagesVerified && SystemRequested && AndroidBootConfirmed && (!HasManager || ManagerInstalled)`。
  - `cond == false` → 直接返回 `status="retained"`，**保留全部文件**（便于排障/回滚）。
  - `cond == true` → 校验会话名正则与"路径任一层不是 reparse point"后，**只删除**匹配
    生成镜像正则的文件（见 5.1.3），保留 XML/JSON/日志/`session_cleanup.json`；
    写 `session_cleanup.json`（`status: cleaned|partial`，`deleted[]`，`warnings[]`，
    `deleted_logical_bytes`，`finished_utc`）。UI 日志：
    `"操作成功，自动清理 N 个临时镜像（逻辑大小 X GiB）；日志、XML、识别计划和小型核验记录已保留。硬链接逻辑大小不等于释放空间。"`
  - ⚠️ 坑：成功清理后 `<Stage>\compat_*.img`（四代现场提取的**原始分区镜像**）会被删除，
    即**无法再用 Stage 回滚**。需要保留时必须在清理前手工拷贝。

### 1.11 Sahara/Firehose 握手重同步（唯一一次）

`aT` 重试成立需要**同时**满足：

1. Sahara 失败异常是 `@as` 且 `Executable == "QSaharaServer.exe"`、`ExitCode != 0`，
   输出匹配 `Unable to read packet header\.\s*Only read 0 bytes\.`（忽略大小写），
   **且不**包含 `SAHARA_NAK|\bNAK\b|authenticat|signature|hash verification|Successfully uploaded|protocol completed|bytes transferred|start_image_transfer|Sending image|ReadData|READ_DATA|image_id|Image ID received`；
2. Firehose 探测失败异常是 `@as` 且 `Executable == "fh_loader.exe"`、`ExitCode != 0`，
   输出匹配 `target is in SAHARA mode|target is speaking SAHARA`（忽略大小写），
   **且不**包含 `value\s*=\s*["']NAK["']|authenticat|signature|hash verification`；
3. 本次尚未重试过（`attempted == false`）。

成立后：写 `edl_handshake.json`（`schema=1, port, initial_hello_missing=true, firehose_reported_sahara=true,
sahara_resync_attempts=1, state="started", partition_writes=0, device_reset=false`）→ 再次端口守卫 →
重发 Sahara（带 `-k -i`）→ 再探 Firehose；成功则 `state="firehose_confirmed"`，失败 `state="firehose_not_confirmed"`。
日志：`"首次未收到 Sahara 握手，设备仍报告 Sahara；核对同一 USB 目标后，最多重新同步一次握手并发送原机型引导。不会刷分区或重启设备。"`

### 1.12 进度条（`y`）

`new y(totalBytes, progress)`：`totalBytes` 为预计总字节；采样任务每 150 ms 统计一次
"目标文件已存在部分之和（不超过各自预期长度）"，单调取 max，映射 0..99；命令返回后
`done += Σ预期长度`；全部完成后 `y.A()` 断言 `done == total` 并报 100，否则抛
`"回读进度计数不完整"`。

各流程的 `totalBytes` 约定：

| 场景 | total |
|---|---|
| 纯读（四代 `dynamic-*` 提取 / 五代 `gen5_preliminary` / 无极 `wuji_preliminary`） | `Σ Count*4096` |
| 写+回读（四代每槽、五代/无极单分区写） | `Σ Count*8192`；回读哈希采样回调另计 |
| misc 控制 | 不建进度条 |

---

## 2. 四代 TB322FC：现场动态 Root

### 2.0 适用分支一览（先看这张表，2.2 的步骤对三条分支都成立）

| 条件 | 分支 | 写入分区（每目标槽） | 说明 |
|---|---|---|---|
| `BN.A(abl)` = ABL 哈希 == `64fb…`（OS4 移植包） | **OS4 分支** | `boot, init_boot, vbmeta, abl(原样)` | 保留 OS4 ABL；要求 vbmeta 已是 test-key 签名；校验 OS4 全链白名单 |
| `StockSigning != null && StockSigning.Legacy`（原版 < 1.5.10.183） | **legacy 官方** | `init_boot, vbmeta`（内核非原版时再加 `boot`） | 不动 ABL |
| `StockSigning != null && !Legacy`（原版 >= 1.5.10.183） | **新版官方** | `boot, init_boot, vbmeta, abl(test-abl.bin)` | 写 test-abl.bin，需 ABL 兼容性证明 |

`RequiresHyperOs4Proof = (非五代/无极) && !facts.Identity.Supported`：
执行器在读到 ABL 后立即检查 `if (RequiresHyperOs4Proof && !BN.A(abl)) throw "移植系统实际 ABL 不属于已核验 OS4；未授权刷写。"`。

### 2.1 计划前置（`Ba.A`，四代分支）

构造 `Ba plan = Ba.A(facts, managerPackage, aw.A(), modelId, slotsId)` 时逐项校验（任一失败即中止，
**不会进入 9008**）：

1. `BE.A(facts, modelId)`：机型判定（6.2）；四代要求检测/选择结果为 `y700_4`，且资源可用。
2. `facts.Serial` 非空、`facts.Identity != null`、`!OtherLenovoModel`、`BootCompleted == "1"`，
   否则抛 `"请连接 Y700 四代，进入系统并授权 USB 调试；其他联想机型的引导和 ABL 配置尚未接入。"`
3. **内核白名单（硬编码）**：
   `facts.KernelRelease == "6.6.118-android15-8-g350f378eb496-ab14943902-4k"`
   否则抛 `"当前内核的现场修补兼容性未验证，请使用手动方式；GKI 不能通过原分区现场生成。"`
4. `ro.boot.slot_suffix ∈ {"_a","_b"}`，否则抛 `"当前 A/B 槽位未识别，未请求进入9008。"`
5. profile：`aW = BG.a(managerPackage)`（`me.weishu.kernelsu` / `com.sukisu.ultra` / `me.bmax.apatch`，
   见 5.4.1），`aW.system_id = Bu.A(facts, aw.A()).SystemId`（当前系统匹配结果）。
6. `StockSigning = ((modelId=="y700_5"||"y700_5g") ? null : Bb.A(facts))`；`Bb.A` 规则见 5.5.3。
7. `RequiresHyperOs4Proof = modelId 非 5/5g && !facts.Identity.Supported`。

进入执行器后、进 9008 前还会调用 `plan.A(command)` **复检识别**（`BT.a` 重新采集再走一遍 `Ba.A`），
要求 serial/fingerprint/kernel/slot/RequiresHyperOs4Proof/StockSigning.Firmware 全部不变，否则抛
`"识别后系统、内核或槽位发生变化，停止自动 Root，请重新识别。"`。

### 2.2 完整步骤序列（`Bj.A(Ba, preferRoot, basePath, stageOverride=null)`）

> 记号：`fx(x,args,timeout)` = fh_loader（1.4.1）；`rd(xml)` = `--sendxml=<xml> --convertprogram2read`；
> `wr(xml)` = `--sendxml=<xml>`；`xml(name, rows)` = 1.5 模板。

**阶段 A：前置与进入 9008**

1. `BG.A()`：校验 `bin\dynamic-root` 13 个工具的 length+SHA256（5.4.1）。
2. `A.b.a(manifest)`：校验随包程序文件（`rom_manifest.json` 的 `files`，见 5.4.4）。
3. `plan.A(command)`：复检识别（2.1）。
4. `probe().Count != 0` → 抛 `"请先进入 Android 并授权 ADB 后执行自动 Root"`。
5. 磁盘/Stage 创建 + `aB.a(Stage)` + 拷贝 `loader.melf`（1.3）。
6. `status("自动进入9008，准备提取实际启动分区…")`；
   `aG.A(command, preferRoot, probe, wait, log, status, _ => true, plan.Serial)`（1.8）。
7. `port = aq.A(probe())`；`aS.A(command, port, Stage, log, probe)`（2.3 Sahara + Firehose 探测 + 握手重试）。

**阶段 B：读 GPT、布局与槽位校验**

8. 写 `dynamic-gpt.xml`：6 行 `gpt0..gpt5`（`Lun=i, Start=0, Count=6`，filename `root_gpt_<i>.bin`）；
   `fx(port, rd("dynamic-gpt.xml"), 1800)`；每个文件必须 `24576` 字节（解析时校验，见 5.1.1）。
9. `live = ∪ A.b.A(File.ReadAllBytes(root_gpt_<i>.bin), i)`，`i=0..5`（GPT 解析含 CRC 校验、分区名去重等）。
10. `aL.A(live, BA.A().layout)`：**四代布局锚点校验**（15 个分区，6.3.1），失败抛
    `"机型分区核验失败：<name> 与 TB322FC 布局不匹配，未授权刷写。"`
11. `BP.A(Stage, live, log)`：活动槽判定与 GPT 一致性（2.5.1）；返回 `bP2`。
    `bP2.Current != plan.Slot` → 抛 `"Android 槽位与实际 GPT 路由不一致，停止提取后的修补"`。
12. `TargetSlot = plan.Slots.A(bP2.Current)`；`WrittenSlots = plan.Slots.ToString()`
    （`"A 槽"` / `"B 槽"` / `"双槽 A + B"`）。
13. 若 `plan.Slots.a(bP2.Current)`（存在与当前槽不同的目标槽）：
    `status("读取 A/B 系统签名，核对所选槽位…")`；
    读 `vbmeta_system_a` 与 `vbmeta_system_b`（≤2 个区域，`dynamic-systems.xml`）→ `compat_vbmeta_system_<slot>.img`；
    两文件 SHA256 不等 → 抛 `"A/B 底层系统不同，所选槽位不属于当前系统；未写入 Root。"`

**阶段 C：逐目标槽现场提取 + 构建待写镜像**

对 `foreach target in plan.Slots.Targets`（"a"、"b"，或 ab 时为 a、b 两个）：

14. 选 8 个分区：`{boot, init_boot, vbmeta, vbmeta_system, abl, recovery, dtbo, vendor_boot}` + `_<target>`；
    逐个要求 `Count != 0 && Count*4096 <= 268435456`，否则抛 `"实际启动分区容量不支持自动修补：<name>"`。
15. `status("现场提取 <TARGET> 槽启动镜像，核对 AVB…")`；
    读 `dynamic-source-<target>.xml`（8 行，filename `compat_<name>_<slot>.img`）→ 每个文件长度必须
    `Count*4096`，否则抛 `"分区回读不完整：<name>"`。
16. `dict3 = { 分区名(去后缀) → 文件路径 }`。
17. `if (plan.RequiresHyperOs4Proof && !BN.A(dict3["abl"]))` → 抛（2.0）。
18. `if (BN.A(dict3["abl"]))`（OS4）：读 `pvmfw_<target>` → `compat_pvmfw_<slot>.img`，加入 dict3；
    然后 `BN.a(dict3)` 做 OS4 六分区白名单 + vendor_boot/vbmeta 链核验（5.5.1）。
19. `status("现场修补 <TARGET> 槽，并核对签名…")`；
    `build = BJ.A(dict3, plan.Profile, Stage, command, plan.StockSigning)`（**核心，见 2.4**）。
20. `bootChangedBySlot[target] = build.BootChanged`。
21. 对 `build.Files` 中每个键（其对应的 live 分区 `item`）：
    1. `File.Copy(build.Files[key], Stage\root_<target>_<key>.bin)`；
    2. 校验 `length == item.Count*4096` 且 `SHA256 == build.Hashes[key]`，否则抛
       `"生成镜像长度或 SHA256 不符：<分区>"`；
    3. 记入 `files[item.Name]`、`dictionary[item.Name]`、`list`。
22. `File.Copy(Stage\dynamic-build.json, Stage\dynamic-build-<target>.json)`。

**阶段 D：一致性检查与槽位准备**

23. `Bb.A(plan.Slots, list, legacy, bootChangedBySlot)`：校验"每槽实际待写分区集合"等于
    `Σ_{target} Bb.A(legacy, bootChanged[target]) + "_" + target`；不等 → 抛
    `"Root 写入分区与本次原系统签名分路不符。"`（`legacy` = `StockSigning?.Legacy ?? false`）。
24. 写 `dynamic-slots.json`：`{"selected_slots":[...], "boot_slot":TargetSlot, "generated":{分区名→sha}}`（UTF-8）。
25. `bP2.A(TargetSlot)`（设置目标槽）；`bP2.A(fn)` = **准备切槽**（2.5.2），`fn(cmd,timeout)` 即 `fx(port,...)`。

**阶段 E：切槽 + 逐槽写入 + 完整回读**

26. `bP2.A(fn, beforeWrite: () => WritesStarted = true)` = **执行切槽**（2.5.2；含 `--setactivepartition`）。
27. 对 `foreach target2 in plan.Slots.Targets`：
    1. 重新校验该槽所有文件 SHA 与 `dictionary` 一致，否则抛 `"生成镜像在核验后发生变化：<分区>"`；
    2. 写 `dynamic-program.xml`（该槽所有分区行，filename = `root_<target2>_<key>.bin`）；
    3. 写 `dynamic-verify.xml`（同分区，filename = `root_verify_<partition>.img`）；
    4. `WritesStarted = true`；`status("刷入现场生成的 <profile.label> · <TARGET> 槽…")`；
    5. `fx(port, wr("dynamic-program.xml"), 1800)`；
    6. 若这是最后一个 target → `ImagesWritten = true`；
    7. 回读：`fx(port, rd("dynamic-verify.xml"), 1800)`，进度 `y(Σ Count*8192)`；
       每个分区：`length == Count*4096` 且 `SHA256 == dictionary[partition]`，否则抛
       `"现场 Root 完整回读不符，停止后续写入和启动：<分区>"`；`y.A()`；
    8. `File.Copy(dynamic-program.xml, dynamic-program-<target2>.xml)`、
       `File.Copy(dynamic-verify.xml, dynamic-verify-<target2>.xml)`。
28. `ImagesWritten = ImagesVerified = true`。

**阶段 F：启动到 Android + 安装管理器**

29. `av.a(fn, probe, port, Stage, live.Single(Name=="misc"), log)`（2.6）；
    `SystemRequested = true`；日志 `"已清除 Recovery 启动请求并请求进入 Android，等待系统与 ADB 授权后安装所选管理器。"`
30. `new A.c(manifest, log, progress, confirm, command, null, status, null, null, androidWait)`
    然后 `c2.A(plan, TargetSlot)`（2.7）；`finally` 里回写
    `AndroidBootConfirmed / ManagerInstalled / InstalledManagerSerial`。
31. 回到 UI：`sessionPath = Stage`；写报告；若 `ImagesWritten` 则
    `operation.A("write", Passed, "现场生成的镜像已写入 <WrittenSlots>；不使用预制 Root 包。")`；
    最后按 1.10 条件清理。

### 2.3 四代 Sahara 引导（`aS.A`）

```
aS.A(command, port, Stage, log, probe):
  端口守卫（1.7，端口格式 ^COM[1-9][0-9]*$）
  handshake = new aT(port, probe, Stage, log)          // 记录 InstanceId + Location
  try  QSaharaServer -p \\.\<port> -s 13:loader.melf -t 30        // cwd=Stage, 120s
       log/status "Sahara 引导传输完成。继续独立确认 Firehose，尚未开始写入。"
  catch → 记 ex，log "Sahara 未完成：<msg>。检查设备是否已处于 Firehose 模式。"
  写 connection_probe.xml = <data><nop value="ping"/></data>
  try  fx(port, "--noreset --skipstorageinit --sendxml=connection_probe.xml", 25)   // 走 at.A 校验
       成功 → 端口守卫 → log "Firehose 探测已确认现有引导会话，继续只读 GPT 和备份检查；不会因重试跳过备份或写入确认。"
  catch ex3:
       if aT.A(ex, ex3, resendSahara(-k -i), probeAgain) 成功 → return
       else 抛 "9008 引导握手未建立。尚未开始分区写入，此错误不等于端口被占用。请保留握手日志。Sahara：<…>；Firehose：<ex3.Message>"
```

### 2.4 核心：计划构建 `BJ.A(files, profile, stage, command, stockSigning)`

`files` = `{分区名(不带槽后缀) → 现场提取的完整分区镜像路径}`，至少包含
`boot, init_boot, vbmeta, vbmeta_system, abl, recovery, dtbo, vendor_boot`（OS4 分支再加 `pvmfw`）。
返回值 `BJ { Files{名→输出文件路径}, Hashes{名→sha256}, BootChanged }`。

> 记号：`TEST` = `7728e30f50bfa5cea165f473175a08803f6a8346642b5aa10913e9d9e6defef6`
> （aosp-test-avb 公钥 blob 的 SHA256）；`OEM` = `7b34b55104c8f0f48ae3763b1b20990aa9f8f5f0dffb838d7e31ef506c819281`；
> `STOCK_KERNEL` = `55d1056dd3d11e8cb5ab069a6ccb041731a5d03daadcca6d611fe1f8b3952b05`。

1. `BG.A()`（工具校验）。
2. `bg2 = Bg.a(vbmeta)`；`keyHash = bg2.B()`（Aux 中公钥 blob 的 SHA256）；
   `keyHash ∉ {OEM, TEST}` → 抛 `"现有 AVB 公钥不属于已核验的底层，停止修补"`。
3. `Bo.A(vbmeta, keyHash)`：验签（5.3.4）。
4. `bg2.A(files, null)`：逐个 **tag=2 hash 描述符**，用 `files[分区名]` 重算
   `SHA256(salt || 镜像内容)` 并要求 `image_size == 镜像长度`，否则抛
   `"整包 AVB 哈希与基准不一致：<分区>"`（内部 Bo.A）。
5. `bg2.A(files)`：逐个 **tag=4 chain 描述符**，用描述符内公钥验证 `files[分区名]`（`Bo.A`），
   缺分区抛 `"启动链缺少输入分区：<分区>"`。
6. 对 `boot`、`recovery` 各自：`Bg.a(BH.A(files[x])).A({x: files[x]}, null)` ——
   校验"分区内嵌 vbmeta 的 hash 描述符"与实际镜像一致。
7. 读内嵌资源 `dynamic_trust.json` → `Bh.abl_sha256[]`（3 个，见 5.5.2）。
8. `flag = BN.A(files["abl"])`（OS4 ABL）；`flag2 = stockSigning?.Legacy ?? false`。
9. 若 `stockSigning != null`：
   - `flag` → 抛 `"原系统识别与 OS4 启动链冲突，停止自动签名。"`
   - `stockSigning.A(files)`：解析 `vbmeta_system` 的 property 描述符，要求其 `*.fingerprint` 属性
     匹配 `^Lenovo/TB322FC(?:[_/]|:)`（忽略大小写），且从指纹提取的 ZUXOS 版本**唯一且等于** 
     `stockSigning.Firmware`，否则抛 `"签名系统指纹不属于四代原系统。"` / 
     `"Android 识别版本与所选槽位的签名系统版本不符；未开始刷写。"`
10. 若 `flag`（OS4）：`keyHash != TEST` → 抛 `"OS4 ABL 与现有 AVB 公钥不匹配，停止修补。"`；
    然后 `BN.a(files)`（5.5.1）。
11. 否则若 `!flag2 && ablSha ∉ trust && !BK.A(files) && !Bk.A(files)`：
    - `stockSigning == null` → 抛 `"当前 ABL 的签名/回滚兼容性未验证，不能自动套用免解 BL 路线。"`
    - 否则 `BC.A(files["abl"], BG.A("test-abl.bin"))` → 平台证明（5.5.5）；不通过会抛内部错误。
12. **内核处理**（`kernel = BH.B(boot)`，boot 解析见 5.2.1）：
    ```
    if SHA256(kernel) != STOCK_KERNEL:
        if kernel 中找不到 ASCII "KP1158":  抛 "实际内核二进制与内置驱动未验证匹配，停止修补；没有按版本名称猜测。"
        write Stage\dynamic-kernel.bin = kernel
        kptools.exe -u -i "<dynamic-kernel.bin>" -o "<Stage>\dynamic-unpatched.bin"   (cwd=bin\dynamic-root, 120s)
        kernel = read(dynamic-unpatched.bin)
        if SHA256(kernel) != STOCK_KERNEL:
            读内嵌 dynamic_restore.json（5.5.6）；要求
              length == kernel.Length && input_sha256 == SHA256(kernel) &&
              output_sha256 == STOCK_KERNEL && patches.Length == 44
            否则抛 "APatch 还原后的原始内核未匹配，停止操作"
            逐条应用 patch：offset 合法 && kernel[offset] == before 且 0<=after<=255，否则抛
              "内核精确还原记录不一致"；kernel[offset] = after
            再次校验 SHA256 == STOCK_KERNEL，否则抛 "原始内核精确还原 SHA256 未通过，停止操作"
    ```
13. `flag3 = SHA256(BH.B(原始 boot 的 kernel)) != STOCK_KERNEL`
    （⚠️ 用**原始** boot 判定：设备当前内核不是原版 → 必须重写 boot）。
14. **APatch 模式**（`profile.mode == "APatch"`）：
    ```
    write Stage\dynamic-kernel.bin = kernel(已还原为原版)
    kptools.exe -p -i "<dynamic-kernel.bin>" -k "<bin\dynamic-root\kpimg>" -o "<Stage>\dynamic-patched.bin"  (120s)
    kernel = read(dynamic-patched.bin)
    pos = find(kernel, "KP1158")
    if pos < 0 || pos+332 > len || kernel[pos+8..pos+12] != {0,3,13,0} || kernel[pos+232..pos+328] != 全 0
        → 抛 "APatch 官方补丁认证字段不符"
    flag3 = true
    ```
15. 若 `flag3`：重建 boot：
    ```
    hdr = boot[0..4096]
    hdr[8..12] = kernel.Length (u32 LE)              // kernel_size
    boot' = BH.A(boot, hdr || kernel, "boot")         // 见 5.2.2：4096 对齐 + 内嵌 vbmeta 重签 + footer 更新
    ```
16. `init_boot' = BH.A(init_boot, profile)`（4 参重载，`P_2=null`、`P_3=false`；见 5.2.3）。
17. `keyMap = flag3 ? { "boot": testKeyPubBlob } : null`（替换 chain 公钥；只替换 boot）。
18. `vbmeta' = bg2.A({ "init_boot": BH.a(init_boot') }, keyMap)`：
    - `BH.a(init_boot')` = 去掉 AVB footer 后的内容（长度 = footer.original_image_size）；
    - 更新 init_boot 的 hash 描述符（image_size + digest = SHA256(salt||content)）；
    - 若 `keyMap` 非空，替换 `boot` 的 chain 公钥（要求原公钥长度相同）；
    - 重签（5.3.5；要求原 vbmeta 算法为 RSA4096-SHA256，否则无法签名）。
19. 输出表 `[(boot, boot'), (init_boot, init_boot'), (vbmeta, vbmeta'), (abl, flag ? 原 abl : test-abl.bin)]`。
20. 对 `Bb.A(flag2, flag3)` 返回的分区集合（5.4.3），逐个写 `Stage\root_<名>.bin` 并记录
    `Files[名]`、`Hashes[名] = SHA256(文件)`。
21. `merged = files 覆盖为输出文件`；
    `Bo.A(Files["vbmeta"], TEST)`：新 vbmeta 必须是 test-key 签名，否则抛（内部 `"启动链公钥不匹配"`）。
22. `bg3 = Bg.a(vbmeta')`；`bg3.A(merged, null)` 重算并校验所有 hash 描述符；
    `bg3.A(merged)` 校验所有 chain 描述符（boot 用新 test 公钥验证 boot'；recovery/vbmeta_system 用各自链公钥）。
23. `Bg.a(BH.A(boot')).A({boot: boot'}, null)`：校验 boot' 内嵌 vbmeta。
24. 写 `dynamic-build.json`：
    ```json
    {"manager": "<profile.label>",
     "source": {"<分区名>": "<输入文件 sha256>"},
     "generated": {"<分区名>": "<输出文件 sha256>"},
     "signature_verified": true,
     "stock_kernel_sha256": "55d105…",
     "prebuilt_firmware_used": false,
     "stock_version": "<StockSigning.Firmware 或 null>",
     "legacy_stock_signing": <flag2>,
     "abl_written": <Files.ContainsKey("abl")>}
    ```

### 2.5 槽位（A/B）处理

#### 2.5.1 活动槽判定与一致性（`BP.A(stage, live, log)`）

1. 取 `boot_a`、`boot_b`；`flagA = (boot_a.Attributes & 0x0004000000000000) != 0`、
   `flagB = 同 boot_b`；要求 `flagA != flagB`，否则抛 `"GPT 中 A/B 活动槽标记不明确，未写入。"`
   `Current = flagA ? "a" : "b"`。
2. 任一活动槽的属性带 `0x0080000000000000`（不可启动）→ 抛 `"当前槽位被标记为不可启动，停止 Root 更新。"`
3. 对每个 `Name.EndsWith("_a") && Lun ∉ {1,2}` 的分区：必须存在同名 `_b`（仅末字符替换），
   且两者 `Lun` 相同、活动槽标记与上面一致；否则抛 `"GPT 槽位标记不一致：<name>，未写入。"`
4. `log("GPT 活动槽：<A|B>；写入前将核对目标槽位。")`

> 槽位属性位：`0x0004000000000000` = bit50（活动槽标记）、`0x0080000000000000` = bit55（不可启动标记）。
> 属性是 little-endian u64，位于 GPT 分区项偏移 +48；改属性时写的是 `+54` 这一**字节**（即 bit48..55 段）。

#### 2.5.2 切槽（`BP.A(fn /*准备*/)` 与 `BP.A(fn, beforeWrite)` /*执行*/）

**准备**（`Current == Target` 时直接返回）：

1. 对 LUN 0..5（**跳过 1、2**）中"存在 `_a` 分区"的 LUN：
   - `p2 = File.ReadAllBytes(Stage\root_gpt_<lun>.bin)`；`A(p2, 4096)` 校验 GPT 头
     （`EFI PART`、rev==0x10000、header_size∈[92,4096]、+20 保留字段==0、header CRC 正确）；
   - 约束：`p2.Length == 24576`；`my_lba(4120) == 1`；`entries_lba(4168) == 2`；
     `num_entries(4176) ∈ [1,128]`；`entry_size(4180) == 128`；`lastLba = alternate(4128) > 6`；
     `first_usable(4136) >= 6`；`last_usable(4144) < lastLba - 4`；无分区越过 `last_usable`；
     否则抛 `"切槽所需 GPT 布局不支持，未写入。"`
   - 记录 `disk { Lun, Last=lastLba, Primary=p2, PrimaryRegion{Start=1,Count=5},
     BackupRegion{Start=lastLba-4,Count=5} }`。
2. 若没有任何 disk 含 `boot_a` → 抛 `"未找到可切换的 boot 槽位表。"`
3. 读全部备份 GPT：`root_slot_read.xml`（每个 disk 一行 `slot_backup_before_<lun>.bin`）→
   `fx(port, rd(xml), 120)`。
4. 逐个 disk 校验备份 GPT（`backup` 20480 字节，header 在偏移 16384）：
   `my_lba(16408) == Last`、`alternate(16416) == 1`、`entries_lba(16456) == Last-4`、
   `primary[4136..4168] == backup[16424..16456]`（first_usable/last_usable/disk_guid）、
   `primary[4176..4188] == backup[16464..16476]`、分区项数组相等、分区项 CRC 相等；
   任一不符 → 抛 `"主 / 备用 GPT 不一致，停止切槽。"`
5. 生成新 GPT：
   - `next = primary.Clone()`；枚举分区项（起始 8192，每项 128 字节）：类型 GUID 全 0 跳过；
     名字 = UTF-16LE @+56 长 72，去尾部 `'\0'`；
   - 对每个名字以 `_a` 结尾的项：找配对 `_b`（无 → 抛 `"缺少配对 B 分区：<name>"`）；
     **交换两项的前 16 字节（分区类型 GUID）**（槽位路由切换）；
     活动标记：`next[active+54] = primary[active+54] | 4`，`next[inactive+54] = primary[inactive+54] & ~4`；
     若 `name == "boot_a"`：`next[active+54] = 63`，`next[inactive+54] = (primary[inactive+54] & ~7) | 2`；
   - `entryBytes = num_entries*128`；重算主 GPT：`A(next, 4096, 8192, entryBytes)`
     （先写分区项 CRC @header+88，再清 header CRC @+16 后重算）；
   - 备份：`nb = backup.Clone(); Array.Copy(next, 8192, nb, 0, entryBytes); A(nb, 16384, 0, entryBytes)`；
   - 重建后再调用一次 `A.b.A(next, lun)`（`A\b.cs` 的 GPT 解析）做最终结构/CRC/重名校验；
   - `NextPrimary = next[4096..]`（20480）、`NextBackup = nb`（20480）；
     写 `slot_primary_request_<lun>.bin`、`slot_backup_request_<lun>.bin`。

**执行**：

- `Current == Target` 分支：
  1. 读全部 6 LUN GPT（`root_slot_current.xml`，`gpt<lun>` 0..6 扇区，120s），与 `root_gpt_<lun>.bin`
     逐字节比较，不同 → 抛 `"确认期间 GPT / 当前槽位已改变，停止 Root 写入。"`
  2. `beforeWrite()`（置 `WritesStarted=true`）
  3. `fx(port, "--setactivepartition=<Target=="a"?1:2>", 120)`
  4. 日志 `"已在 <TARGET> 槽；GPT 再次核对一致，已设置对应启动 LUN。"`
- `Current != Target` 分支：
  1. 读 `root_slot_fresh.xml`（每个 disk：主区 + 备区），校验
     主区回读 == `disk.Primary[4096..]`、备区回读 == `disk.Backup`，否则抛
     `"确认期间 GPT 已变化，未切槽或刷 Root。"`
  2. `beforeWrite()`
  3. `foreach side in { "backup", "primary" }`：
     写 `root_slot_<side>_write.xml`（区域 + `slot_<side>_request_<lun>.bin`）→ `fx(wr,120)`；
     写 `root_slot_<side>_verify.xml`（区域 + `slot_<side>_verify_<lun>.bin`）→ `fx(rd,120)`；
     逐 disk 回读必须等于 `NextBackup` / `NextPrimary`，否则抛
     `"切换目标槽位的 GPT 回读失败，停止 Root 写入和启动。"`
  4. `fx(port, "--setactivepartition=<1|2>", 120)`；`Current = Target`；
     日志 `"<TARGET> 槽主 / 备用 GPT 完整回读一致，已设置对应启动 LUN，继续仅写目标槽 Root 镜像。"`

### 2.6 misc 控制与重启（`av.a` / `av.A`）

`av.a` = "清 Recovery 标记后进 Android"（三代动态 Root 都用它）；`av.A` = "设置 Recovery 启动"（其他流程用）。

1. 入参 region 必须 `Name=="misc" && Lun==0 && Count>=1`，否则抛 `"misc 分区无效，未请求启动 Recovery。"`
2. 使用 1 扇区区域：`{Name="misc", Lun, Start, Count=1}`。
3. 三个工作文件 `recovery_misc_before.bin` / `recovery_misc_request.bin` / `recovery_misc_readback.bin`
   任一已存在 → 抛 `"Recovery 工作文件已存在，停止以避免使用旧回读。"`
4. 读：`recovery_misc_read.xml` → `fx(rd,120)` → 必须 4096 字节，否则抛
   `"Recovery 启动标记读取长度不符，未请求重启。"`
5. 生成 request：
   - `clone`；`Array.Clear(0,32)`；`Array.Clear(64,768)`；
   - Android 变体（`av.a`）：不再写任何东西（清空即"正常启动"）；
   - Recovery 变体（`av.A`）：`"boot-recovery"` @0、`"recovery\n"` @64。
6. 写 request → `fx(wr,120)`；写 verify XML → `fx(rd,120)`；回读必须等于 request，否则抛
   `"Recovery 启动标记回读不一致，保持当前状态，未发送重启命令。"`
7. `status("<Recovery|Android> 启动标记完整回读一致；保留 misc 其他字段和 A/B 元数据，未设置清除数据参数。")`
8. `fx(port, "--reset", 120)`；`status("已清除 Recovery 启动请求并请求进入 Android，等待系统与 ADB 授权后安装所选管理器。")`

### 2.7 管理器安装（`A.c.A(Ba plan, string targetSlot)`）

1. `BG.A()`；`aW = BG.a(plan.Profile.package_name)`；要求
   `targetSlot == plan.Slots.A(plan.Slot)` 且 `aW.id/apk_path/version_code` 与 plan.Profile 相同，
   否则抛 `"现场 Root 的管理器或目标槽位不符"`。
2. 等待 Android+ADB（最多 10 分钟）：
   - `status("等待系统启动和 USB 调试授权…")`；`androidWait()`；`A.b.a(manifest)`；
   - `log("等待系统启动及 USB 调试授权（最多 10 分钟）。请在平板上解锁屏幕并允许这台电脑调试。")`
   - 循环（每 2.5s）`adb devices`：
     - 匹配 `^([^\s]+)\s+(device|unauthorized|offline|recovery|sideload)\s*$`（多行）；
     - `>1` → 抛 `"发现多台 ADB 设备，停止安装。请只连接刚刷机的 Y700，然后点击“安装管理器”。"`
     - `==1 && state=="device"`：序列号必须等于计划 serial（否则抛
       `"系统启动后 ADB 序列号发生变化，停止安装管理器，请核对目标平板。"`），
       且 `sys.boot_completed == "1"` → 结束等待；
   - 超时 → 抛 `"刷写已完成，但尚未获得 ADB 授权。完成平板初始化并开启 USB 调试后，点击“安装管理器”，不用重刷。"`
3. `AndroidBootConfirmed = true`；`InstalledManagerSerial = serial`。
4. 复检（plan 非空路径）：`plan.A(command, serial)` → `Ba.A(facts, modelId)` + `BE.A`，
   要求 serial/fingerprint/KernelRelease 不变，否则抛 `"刷后设备、系统或底层内核发生变化，停止管理器安装。"`
5. 槽位复核：`BP.A(command, serial)` = `adb shell getprop ro.boot.slot_suffix` 必须是 `_a`/`_b`，
   取出槽字母；若与 `targetSlot` 不同 → 抛
   `"启动后槽位 <X> 与本次 Root 目标 <Y> 不一致，停止安装管理器，请检查启动链。"`
   日志 `"目标 ADB 序列号：<serial>；槽位：<X>。"`
6. `status("正在安装 <label> 管理器…")`；
   `adb -s <serial> install -r "<apk>"`（180s，允许失败后解析输出）：
   - 输出含 `Success` 通过；
   - 含 `VERSION_DOWNGRADE` 或 `UPDATE_INCOMPATIBLE` 且 `confirm(...)` 同意 →
     `adb uninstall <pkg>`（必须含 Success，否则抛 `"卸载管理器失败，请在平板上处理后补装。"`）→
     `adb install "<apk>"`（无 `-r`）；
   - 仍无 Success → 抛 `"刷写已完成，管理器安装失败：<输出>。处理提示后点击“安装管理器”。"`
7. 版本核对：`adb shell dumpsys package <pkg>` 必须匹配 `versionCode=<plan.Profile.version_code>\b`，否则抛
   `"管理器版本核对失败，请查看平板。"`
8. `ManagerInstalled = true`；`adb shell monkey -p <pkg> -c android.intent.category.LAUNCHER 1`；
   `progress(100)`；`log("<label> 管理器已安装并打开。请在平板首页确认 root 状态。")`
9. 若 `auth_mode == "official-signature-uid"`（APatch）：追加日志
   `"APatch 使用配套官方签名认证，无需填写 SuperKey。若首页显示 AndroidPatch 未安装，可在管理器内完成安装；若内核补丁仍未安装，请反馈本次日志。"`
   若 `superkey_path` 非空：追加 `"APatch 认证 SuperKey 位于：<绝对路径>。请在管理器填写，勿公开分享。"`

---

## 3. 五代 TB323FU：LKM 方案（`efisp` + `init_boot`）

### 3.1 计划前置（`Ba.A` 五代分支）

1. `BE.A(facts, modelId)` → 必须 `y700_5`（否则抛 `"选择的 <name> 与检测到的 <name> 不一致，请重新选择。未请求进入9008。"` /
   `"未识别受支持的 Y700 机型，请重新选择；自动免解仅提供 Y700 机型。"`）。
2. `BL.A()`：校验 `bin\gen5-root` 全部资源（5.4.2），含 `efisp.efi` 的尺寸/PE 结构校验。
3. `aW = BG.a(managerPackage)`；`BL.A(aW)`（返回 LKM 模块路径）：
   - `me.weishu.kernelsu` → `<Base>\bin\gen5-root\ksu-android16-6.12.ko`
   - `com.sukisu.ultra` → `<Base>\bin\gen5-root\suki-android16-6.12.ko`
   - 其它（APatch 等）→ 抛 `"五代 android16-6.12 先提供 KernelSU 与 SukiSU LKM；APatch 当前配套内核修补尚未核验，未进入9008。"`
4. `ro.boot.slot_suffix ∈ {_a,_b}`，否则抛 `"五代 A/B 槽位未确认，未请求进入9008。"`
5. `aW.system_id = "gen5_dynamic"`。

### 3.2 引导：五代多镜像 + 双版本降档（`BL.A(command, port, stage, probe, log)`）

1. `BL.A()` 资源校验（失败文案 `"五代资源缺失或校验失败：<name>"`）。
2. 依次尝试加载器版本 `["2.0.11.043", "2.0.02.083"]`（高版本优先）：
   1. 端口守卫（`list.Count==1 && list[0].Port == port`，否则抛
      `"9008 目标设备或端口变化，未继续发送引导。"`）；
   2. `folder = <Stage>\loader_<version>`；`Directory.CreateDirectory`；
      把 `bin\gen5-root\<version>\*` 全部文件复制进 folder（`overwrite: true`）；
   3. `status("发送五代多镜像引导：<version>；尚未开始写入。")`；
   4. **首次发送**（无 `-k -i`）：见 1.4.2；要求输出含
      `Successfully uploaded all images`，否则抛 `"未返回全部引导镜像完成标记。"`；
      异常仅记录（`list` 收集 `<version>：<msg>`，`log("本次引导未确认：<msg>")`）；
   5. 端口守卫；
   6. 写 `<Stage>\gen5_connection_probe.xml`（nop ping XML）；
   7. **Firehose 探测**：`handshake.A()` →
      `fh_loader --port=\\.\<port> --memoryname=ufs --zlpawarehost=1 --noprompt --noreset --skipstorageinit
       --search_path=<Stage> --sendxml=gen5_connection_probe.xml`（25s，走 `at.A` 常规校验）→ `handshake.A()`；
   8. 探测成功 → 端口守卫 → `status("五代 Firehose 会话已确认；继续读取 GPT。")` → 返回该版本号（写入
      `gen5LoaderVersion`，后续写路径的 `Bl.Loader` 依赖它，见 3.5）；
   9. 探测失败 → 调用 `aT.A(saharaEx, probeEx, resend(带 -k -i), probeAgain)`：
      - 若握手重同步成立且第二次探测成功 → 返回该版本号；
      - 否则记录 `"<version> 探测：<msg>"`，`log`：
        高版本 → `"高版本引导未建立可用会话；核对同一端口后尝试低版本。"`；
        低版本 → `"两套引导均未建立可用会话。"`
3. 两套都失败 → 抛 `"五代引导均未确认，未开始任何分区写入：<以；连接的失败摘要>"`。

### 3.3 执行器 `Bj.a(Ba, preferRoot, basePath, stageOverride=null)`

**阶段 A：前置与进入 9008**

1. `BG.A()`；`BL.A()`（资源校验）；`modulePath = BL.A(plan.Profile)`；
   `A.b.a(manifest)`；`plan.A(command)`（复检）。
2. `probe().Count != 0` → 抛 `"五代自动 Root 请先在 Android 中识别并授权 ADB。"`
3. 磁盘/Stage（后缀 `_gen5_root_`）+ `aB.a(Stage)`。
4. `status("五代进入9008，准备高版本引导…")`；
   `aG.A(command, preferRoot, probe, wait, log, status, _ => true, plan.Serial, gen5: true)`（1.8）。
5. `port = aq.A(probe())`；`gen5LoaderVersion = BL.A(command, port, Stage, probe, log)`（3.2）。

**阶段 B：读 GPT、布局与槽位**

6. 写 `gen5_gpt.xml`（6 行 gpt0..5，filename `root_gpt_<i>.bin`）→ `fx(rd, 1800)`；
   逐 LUN 解析并额外校验 `lastUsable = u64(gpt, 4144)`：
   `任何分区 Start > lastUsable || Count > lastUsable - Start + 1` → 抛
   `"五代 GPT 分区超出有效范围。"`
7. `BL.A(list)`：必需分区 `{boot_a,boot_b,init_boot_a,init_boot_b,vbmeta_a,vbmeta_b,
   vbmeta_system_a,vbmeta_system_b,misc,efisp}` 各恰好 1 个（缺失/重复 →
   `"五代必需分区缺失或重复：<name>"`）；跨 LUN 重名 → `"五代 GPT 存在跨 LUN 重名分区。"`；
   每 LUN 内按 Start 排序后不得越界/重叠（`"五代 GPT 范围越界或重叠。"`）；
   `efisp.Count*4096 >= 819200 && efisp.Count <= 16384`（`"五代 efisp 分区容量不符。"`）；
   `misc.Lun == 0`（`"五代 misc 布局不支持，未授权写入。"`）。
8. 写 `gen5-layout.json`：
   `{"schema":1,"sector_size":4096,"loader_version":"<gen5LoaderVersion>",
     "partitions":[{"name","lun","start","sectors","attributes"}...]}`（顺序 = GPT 解析顺序）。
9. `bP2 = BP.A(Stage, list, log)`；`bP2.Current != plan.Slot` → 抛
   `"五代 ADB 与 GPT 槽位不一致，未写入。"`
10. `authorizedSlots = plan.Slots.Id`（`"a"|"b"|"ab"`，用于 3.5 的写入归属校验）；
    `TargetSlot = plan.Slots.A(bP2.Current)`；`WrittenSlots = plan.Slots.ToString()`；
    `other = plan.Slots.a(bP2.Current)`。

**阶段 C：只读预检**

11. `readSet = list.Where(p => selected.Any(s => p.Name == "init_boot_"+s)
     || (other && p.Name ∈ {boot_a,boot_b,vbmeta_system_a,vbmeta_system_b}))`
12. `status("读取五代所选槽位，准备现场修补…")`；
    `a(port, readSet, "gen5_preliminary.xml")` → `gen5_source_<分区名>.img`（预算：`Count ∈ [1,65536]`，
    否则抛 `"五代启动分区超过回读预算：<name>"`；长度不足 → `"五代回读长度不完整：<name>"`）
13. `other` 为真时：`SHA256(boot_a) != SHA256(boot_b)` 或 `SHA256(vbmeta_system_a) != SHA256(vbmeta_system_b)`
    → 抛 `"五代 A/B 启动链或系统不同，所选槽位与当前系统不匹配；未写入 Root。"`

**阶段 D：构建待写镜像**

14. 对每个 target：`init_boot = read(gen5_source_init_boot_<target>.img)`；
    `patched = BH.A(init_boot, plan.Profile, modulePath)`（3 参重载 = 五代 LKM 路径，见 5.2.4）；
    写 `gen5_root_init_boot.img`（a 槽）或 `gen5_root_init_boot_b.img`（b 槽）；
    要求 `patched.Length == init_boot分区.Count*4096`，否则抛 `"五代生成镜像与所选槽位容量不符。"`；
    `mapInit[target] = 路径`；`mapRawHash[target] = SHA256(原始 init_boot 读回内容)`。
15. `plan.Slots.A(list.Where(init_boot_<selected>), "init_boot")`：目标槽集合必须与所选槽位一致，
    否则抛 `"Root 写入目标与本次所选槽位不一致，未授权写入。"`
16. `efispRegion = list.Single(Name=="efisp")`；
    `efi = read(BL.A("efisp.efi"))`（819200 字节，长度/PE 校验已在 `BL.A()` 做过）；
    `buf = new byte[efispRegion.Count*4096]`；`Buffer.BlockCopy(efi, 0, buf, 0, efi.Length)`；
    写 `gen5_root_efisp.img`。
17. `generatedHash = { mapInit.Values, efisp 路径 } → SHA256`；
    写 `gen5-build.json`：
    ```json
    {"model":"TB323FU","manager":"<package_name>","target_slots":["a"...],"boot_slot":"<a|b>",
     "init_boot_sources":{"a":"<原始 init_boot sha256>"},"generated":{"<文件路径>":"<sha256>"},
     "raw_init_boot":true,"vbmeta_parsed":false,"hardware_tested":false}
    ```

**阶段 E：GPT 复核 → efisp 写入 → 切槽 → init_boot 写入**

18. `bP2.A(TargetSlot)`；`bP2.A(fn)` 准备切槽（2.5.2）。
19. 写 `gen5_fresh_gpt.xml`（6 LUN，filename `gen5_fresh_gpt_<i>.bin`）→ `fx(rd)`；
    与 `root_gpt_<i>.bin` **逐字节**比较，任一不同 → 抛
    `"写入前五代 GPT 已变化，未刷写 efisp。"`
20. `SHA256(gen5_root_efisp.img) != generatedHash[efisp]` → 抛 `"五代 efisp 在核验后改变。"`
21. 写 efisp + 完整回读：`A(port, efispRegion, "gen5_root_efisp.img", "gen5_efisp")`（3.4 + 3.5）。
22. `bP2.A(fn, beforeWrite: () => WritesStarted = true)` 执行切槽（2.5.2）。
23. 对每个 target：`SHA256(mapInit[target]) != generatedHash[mapInit[target]]` → 抛
    `"五代 init_boot 在核验后改变。"`；
    `status("写入五代 <TARGET> 槽 init_boot，完整回读核对…")`；
    `A(port, init_bootRegion_<target>, mapInit[target], "gen5_init_boot" + (target=="a" ? "" : "_b"))`。
24. `ImagesWritten = ImagesVerified = true`。
25. `av.a(fn, probe, port, Stage, miscRegion, log)`；`SystemRequested = true`。
26. 管理器安装 `c2.A(plan, TargetSlot)`（2.7）；回写三个状态字段。

### 3.4 单分区"写 + 完整回读"（五代 `Bj.A(port, region, file, tag)`）

```
num = region.Count * 4096
if file.Length != num            → 抛 "五代生成镜像与 GPT 长度不符。"
sha = SHA256(file)
写 <tag>_program.xml（单行 program，filename = Path.GetFileName(file)）
WritesStarted = true
A(port, "--sendxml=<tag>_program.xml", 1800, new Bl(Stage, tag, gen5LoaderVersion, region, sha, authorizedSlots))
      // 走 3.5 的 trace 校验
写 <tag>_verify.xml（单行 program，filename = "<tag>_verify.img"）
y = new y(num*2, progress)
y.A(() => A(port, "--sendxml=<tag>_verify.xml --convertprogram2read"), [{Path:"<Stage>\<tag>_verify.img", Length:num}])
回读文件长度 != num 或 SHA256 != sha → 抛 "五代完整回读 SHA256 不符：<分区>；已停止后续写入和重启。"
y.A()
```

`Bl`（写入上下文，供 3.5 校验）：`{Stage, Tag, Loader=gen5LoaderVersion, Target=region 的副本（Name/Lun/Start/Count）, ImageHash, AuthorizedSlots, PreviousTrace=BM.C(Stage)}`。
`BM.C(Stage)` = 读 `<Stage>\port_trace.txt` 的 `(CreationTimeUtc.Ticks, LastWriteTimeUtc.Ticks, Length)` 拼成的指纹，
文件不存在返回 null（用于证明本次写入产生了**新的**通信记录）。

### 3.5 五代写入 trace 校验（`BM.A`）——**这是五代唯一能容忍"假 ERROR"的地方**

1. 若输出中**不**包含下列两条已知诊断的任一条 → 直接 `at.A(exe, exitCode, output)` 常规校验，结束。
   - `ERROR: invalid gpt entry number 128 entry size 128`
   - `ERROR: fail to get custom partitiont`（原文如此，末尾无 `i`）
2. 出现任一已知诊断时，必须**同时**满足（否则抛 `"五代附加探测兼容条件不满足，已停止；不会忽略退出码或其他引导错误。"`）：
   - `exitCode == 0`；
   - `Bl.Loader == "2.0.11.043"`（**仅这个版本的 loader 会产生该诊断**）；
   - `Path.GetFullPath(exe) == Path.GetFullPath(BL.A("tools/fh_loader.exe"))`。
3. 精确组合校验：两条诊断各**恰好 1 次**、且 `invalid gpt entry…` 在 `fail to get custom partitiont` **之前**；
   接受两种形式：`INFO: TARGET SAID: '<原文>'` 或 `<log value="<原文>" />`。
   不符 → 抛 `"五代引导提示不是本次已确认的精确附加探测组合，已停止后续写入。"`
4. 去掉这两行后，对剩余输出做常规 `at.A`；若仍有 `\bERROR\b` → 抛
   `"五代传输含其他错误，未允许继续。"`
5. 目标归属必须匹配（否则抛 `"五代附加提示仅可核对本次 efisp / 所选 init_boot 单条写入。"`）：

   | Tag | Target.Name | AuthorizedSlots | 允许的镜像文件名 |
   |---|---|---|---|
   | `gen5_efisp` | `efisp` | 任意 | `gen5_root_efisp.img` |
   | `gen5_init_boot` | `init_boot_a` | `a` 或 `ab` | `gen5_root_init_boot.img` |
   | `gen5_init_boot_b` | `init_boot_b` | `b` 或 `ab` | `gen5_root_init_boot_b.img` |

   另外 args 必须含 `--sendxml=<tag>_program.xml` 且**不含** `--convertprogram2read`；`Target.Count != 0`。
6. `BL.A()` 再次资源校验；读取
   `<Stage>\<tag>_program.xml`（≤64 KiB）、镜像文件、（`port_trace.txt`）。要求：
   - `port_trace.txt` 存在、≤64 MiB、且其指纹 `!= Bl.PreviousTrace`（必须是**本次**新产生的），
     否则抛 `"缺少本次新生成的通信记录，不能确认五代写入；已停止后续操作。"`
   - 镜像长度 == `Target.Count*4096` 且 SHA256 == `ImageHash`，XML ≤64 KiB，否则抛
     `"五代写入 XML 或镜像在核验后改变。"`
7. 解析 program XML：`root == <data>` 且恰有 1 个 `<program>`，属性恰 8 个，且
   `filename/label/SECTOR_SIZE_IN_BYTES=4096/file_sector_offset=0/sparse=false/start_sector/
   num_partition_sectors/physical_partition_number` 与 `Bl.Target` **逐项相等**，否则抛
   `"五代当前 XML 不是唯一写入条目。"` / `"五代写入条目与本次已核验 GPT 目标不一致。"`
8. 读 `port_trace.txt` 全文 → 先做第 3 步的精确组合校验 → 去掉诊断行后逐行检查
   （排除 `DEBUG:` 行后不得再有 `ERROR`）→ 调 `at.A(traceText, Stage, {program 行})`：
   - `{All Finished Successfully}` 恰好 1 次；
   - 每条 program 必须对应一行 `INFO: {<program> FILE: '<绝对路径>'}`，路径 == `Path.GetFullPath(Stage\filename)`；
   - 每条 program 之后、下一条 program 之前，必须依次恰好出现
     `<response value="ACK" rawmode="true" />` 1 次 → `<response value="ACK" rawmode="false" />` 1 次 →
     `{SUCCESS}` 1 次（顺序严格）；
   - `{SUCCESS}` 总次数 == program 条数；`{All Finished Successfully}` 必须出现在最后一条 SUCCESS 之后；
   - 任一不符抛 `"本次写入缺少完整且有序的逐条 ACK / SUCCESS：<label>"` /
     `"完整结束标记早于本次最后一条写入确认，记录尾部不完整；已停止后续写入和重启。"`
9. 写 `gen5_<tag>_program_check.json`（字段见 7.4）：
   `{"schema":1,"loader":"...","target":"...","lun":N,"start":N,"sectors":N,"image_sha256":"...",
     "program_rows":1,"fresh_ordered_ack_success":true,"images_verified":true,
     "readback_requested":true,"exit_code":0,"xml_checked":true,"trace_fresh":true,"hardware_tested":false}`
10. `log("五代引导附加 oemowninfo 探测提示已精确核对：退出码、本次 XML、全新通信记录和有序 ACK / SUCCESS 一致。立即完整回读 SHA256；回读通过前不允许下一条写入或重启。")`

> ⚠️ 坑：不要"看到 ERROR 就失败"，也不要"看到 ERROR 就放行"。判定必须按上面 5 条组合条件，
> 且**只能**用于 2.0.11.043 的这个单条写入场景；任何其他 ERROR/NAK/退出码都必须中止。

---

## 4. 无极 TB324ZC：ABL + `efisp` + `init_boot`

### 4.1 计划前置（`Ba.A` 无极分支）

1. `BE.A(facts, modelId)` → `y700_5g`。
2. `Bm.A()`：校验 `bin\wuji-root` 15 项资源（5.4.3），含 `efisp.efi`（200704，PE/ARM64）与
   `abl.img`（1048576，ELF32/EM_ARM）结构校验，失败文案 `"无极资源缺失或校验失败：<name>"` /
   `"无极 EFI 格式或固定校验值不符。"` / `"无极 ABL 容器或固定校验值不符。"`
3. `aW = BG.a(managerPackage)`；`Bm.A(aW)` → LKM 模块路径：
   - `me.weishu.kernelsu` → `bin\wuji-root\ksu-android16-6.12.ko`
   - `com.sukisu.ultra` → `bin\wuji-root\suki-android16-6.12.ko`
   - 其它 → 抛 `"无极目前支持配套 KernelSU / SukiSU LKM；APatch 尚未核验，未请求进入9008。"`
4. `ro.boot.slot_suffix ∈ {_a,_b}`，否则抛 `"无极 A/B 槽位未确认，未请求进入9008。"`
5. `aW.system_id = "wuji_dynamic"`。

### 4.2 引导：无极专用引导（`Bm.A(command, port, stage, probe, log)`）

1. `Bm.A()` 资源校验（15 项，`Count == 15`）。
2. 端口守卫：`\ACOM[1-9][0-9]*\z` + `list.Count == 1 && list[0].Port == port`，否则抛
   `"无极9008目标或端口变化，已停止。"`
3. `handshake = new aT(port, probe, Stage, log)`。
4. `folder = <Stage>\wuji_loader`；创建；把 `bin\wuji-root` 下扩展名 ∈ `{.xml,.elf,.mbn}` 的文件
   （`qsahara_device_programmer.xml, multi_image.mbn, multi_image_qti.mbn, prog_firehose_ddr.elf,
   sequencer_ram.elf, signed_firmware_soc_view.elf, tme_config.elf, xbl_config_devprg.elf, xbl_sc.elf`）
   复制到 folder（**按 `qsahara_device_programmer.xml` 校验出的 image 清单逐条传**，见 1.4.2）。
5. 首次发送（无 `-k -i`）→ 成功要求 `Successfully uploaded all images`；异常→
   `log("无极 Sahara 未确认，检查现有 Firehose 会话：<msg>")`（不中止）。
6. 端口守卫；写 `wuji_connection_probe.xml`（nop ping）；
   探测：`handshake.A()` → `bin\wuji-root\tools\fh_loader.exe --port=\\.\<port> --memoryname=ufs
   --zlpawarehost=1 --noprompt --noreset --skipstorageinit --search_path=<Stage>
   --sendxml=wuji_connection_probe.xml`（25s，`at.A` 常规校验）→ `handshake.A()`。
7. 探测失败 → `handshake.A(saharaEx, probeEx, resend(-k -i), probeAgain)`；仍失败 → 抛
   `"无极引导握手未建立，尚未写入分区；此错误不等于端口被占用。" + probeEx.Message`
8. 端口守卫；`log("无极专用引导会话已确认，开始只读核验。")`

### 4.3 执行器 `Bj.B(Ba, preferRoot, basePath, stageOverride=null)`

**阶段 A：前置与进入 9008**

1. `BG.A()`；`Bm.A()`（资源）；`modulePath = Bm.A(plan.Profile)`；`A.b.a(manifest)`；`plan.A(command)`。
2. `probe().Count != 0` → 抛 `"无极自动 Root 请先在 Android 中识别并授权 ADB。"`
3. 磁盘/Stage（后缀 `_root_`）+ `aB.a(Stage)`。
4. `status("无极进入9008，准备专用引导…")`；
   `aG.A(command, preferRoot, probe, wait, log, status, _ => true, plan.Serial, gen5:false, wujiModel:"TB324ZC")`。
5. `port = aq.A(probe())`；`Bm.A(command, port, Stage, probe, log)`（4.2）。

**阶段 B：读 GPT、布局与槽位**

6. 写 `wuji_gpt.xml`（6 行 gpt0..5 → `root_gpt_<i>.bin`）→ `fx(rd)`；解析 + `lastUsable = u64(gpt,4144)`
   范围校验，失败抛 `"无极 GPT 分区超出有效范围。"`
7. `Bm.A(list)`：必需分区
   `{boot_a,boot_b,init_boot_a,init_boot_b,vbmeta_a,vbmeta_b,vbmeta_system_a,vbmeta_system_b,
   abl_a,abl_b,misc,efisp}` 各 1 个（缺失 → `"无极必需分区缺失：<name>"`；重名 →
   `"无极 GPT 存在重名分区。"`）；每 LUN 不越界不重叠（`"无极 GPT 分区越界或重叠。"`）；
   `abl_a/abl_b` 的 `Count*4096 == 1048576`（`"无极 ABL 分区大小不匹配。"`）；
   `efisp.Count*4096 >= 200704 && efisp.Count <= 16384`（`"无极 efisp 容量不匹配。"`）；
   `misc.Lun == 0`（`"无极 misc 所在 LUN 不支持。"`）。
8. 写 `wuji-layout.json`：`{"schema":1,"sector_size":4096,"partitions":[...]}`（bx 结构，无 loader_version）。
9. `bP2 = BP.A(...)`；`bP2.Current != plan.Slot` → 抛 `"无极 ADB 与 GPT 槽位不一致，未写入。"`
10. `TargetSlot = ...`；`WrittenSlots = ...`；`other = plan.Slots.a(bP2.Current)`。

**阶段 C：只读预检**

11. `readSet = init_boot_<selected> (+ other 时 boot_a/b, vbmeta_system_a/b)`；
    `status("读取无极所选槽位，准备现场修补…")`；
    `B(port, readSet, "wuji_preliminary.xml")` → `wuji_source_<分区名>.img`
    （预算 `Count ∈ [1,65536]`，失败 `"无极启动分区超过回读预算：<name>"` / `"无极回读长度不完整：<name>"`）。
12. `other` 时比较 boot_a/b、vbmeta_system_a/b 的 SHA256，不等 → 抛
    `"无极 A/B 启动链或系统不同，所选槽位与当前系统不匹配；未写入 Root。"`

**阶段 D：构建待写镜像**

13. 对每个 target：`init_boot = read(wuji_source_init_boot_<target>.img)`；
    `patched = BH.a(init_boot, plan.Profile, modulePath)`（无极 3 参重载，见 5.2.4）；
    写 `wuji_root_init_boot.img` / `wuji_root_init_boot_b.img`；
    长度必须 == `init_boot分区.Count*4096`，否则抛 `"无极生成镜像与所选槽位容量不符。"`；
    `mapInit[target]`、`mapRawHash[target] = SHA256(原始 init_boot)`。
14. `plan.Slots.A(list.Where(init_boot_<selected>), "init_boot")`。
15. `efisp`：`efi = read(Bm.A("efisp.efi"))`（200704）；`buf = new byte[efispRegion.Count*4096]`；
    拷贝到 0 偏移；写 `wuji_root_efisp.img`。
16. `abl`：`File.Copy(Bm.A("abl.img"), Stage\wuji_root_abl.img)`；
    `plan.Slots.A(list.Where(abl_<selected>), "abl")`；
    对每个 target：`abl分区.Count*4096 == 1048576`，否则抛 `"无极 ABL 与所选槽位容量不符。"`
17. `generatedHash = mapInit.Values + efisp + abl → SHA256`；
    写 `wuji-build.json`（bX 结构，同 3.3 第 17 步，model = `"TB324ZC"`）。

**阶段 E：GPT 复核 → 切槽 → ABL / efisp / init_boot 写入**

18. `bP2.A(TargetSlot)`；`bP2.A(fn)` 准备切槽。
19. 写 `wuji_fresh_gpt.xml` → `fx(rd)`；与 `root_gpt_<i>.bin` 逐字节比较，不同 → 抛
    `"写入前无极 GPT 已变化，未刷写 efisp。"`
20. `bP2.A(fn, beforeWrite: () => WritesStarted = true)` 执行切槽。
21. 对每个 target3：`A(port, ablRegion_<target3>, "wuji_root_abl.img", "wuji_abl" + (a?"":"_b"), generatedHash[abl])`
    —— 4.4 的 5 参重载（带预期 SHA）。
22. `A(port, efispRegion, "wuji_root_efisp.img", "wuji_efisp", generatedHash[efisp])`。
23. 对每个 target4：`SHA256(mapInit[target4]) != generatedHash[mapInit[target4]]` → 抛
    `"无极 init_boot 在核验后改变。"`；
    `status("写入无极 <TARGET> 槽 init_boot，完整回读核对…")`；
    `A(port, init_bootRegion_<target4>, mapInit[target4], "wuji_init_boot" + (a?"":"_b"), generatedHash[mapInit[target4]])`。
24. `ImagesWritten = ImagesVerified = true`。
25. `av.a(...)`；`SystemRequested = true`；管理器安装；回写三状态。

### 4.4 单分区"写 + 完整回读"（无极 5 参重载 `Bj.A(port, region, file, tag, expectedSha)`）

```
num = region.Count * 4096
if file.Length != num                     → 抛 "无极生成镜像与 GPT 长度不符。"
if SHA256(file) != expectedSha            → 抛 "无极镜像在核验后发生变化，停止后续写入。"
写 <tag>_program.xml（单行）
WritesStarted = true
a(port, "--sendxml=<tag>_program.xml")                     // 常规 at.A 校验，无 trace 特判
写 <tag>_verify.xml（filename = "<tag>_verify.img"）
y = new y(num*2, progress)
y.A(() => a(port, "--sendxml=<tag>_verify.xml --convertprogram2read"),
    [{Path:"<Stage>\<tag>_verify.img", Length:num}])
回读长度/SHA 不符 → 抛 "无极完整回读 SHA256 不符：<分区>；已停止后续写入和重启。"
y.A()
```

> 无极没有五代那样的"已知诊断"容忍逻辑：`at.A` 常规校验，任何 ERROR/NAK 立即中止。

---

## 5. 关键常量与二进制格式（**照抄实现，不要凭内存猜**）

### 5.1 分区、槽位与文件名

#### 5.1.1 GPT 结构与校验（`A.b.A(bytes, lun)`）

- 一个 LUN 读取 6 个扇区（24576 字节）：`[0,4096)` 保护性 MBR，`[4096,8192)` GPT 头，`[8192,24576)` 分区项（128×128）。
- GPT 头（从偏移 4096 起）字段偏移：

  | 偏移 | 字段 | 校验/用法 |
  |---|---|---|
  | +0 | signature `"EFI PART"` | 必须 |
  | +8 | revision u32 | 必须 `0x00010000` |
  | +12 | header_size u32 | ∈ [92,4096] |
  | +16 | header_crc u32 | 清 4 字节后 CRC32 必须相等 |
  | +20 | reserved u32 | 必须 0 |
  | +24 | my_lba u64 | 主 GPT 必须 1 |
  | +32 | alternate_lba u64 | = 最后 LBA（记作 `lastLba`） |
  | +40 | first_usable u64 | |
  | +48 | last_usable u64 | 分区不得越界 |
  | +56 | disk_guid 16B | |
  | +72 | entries_lba u64 | 主 GPT 必须 2 |
  | +80 | num_entries u32 | ∈ [1,128] |
  | +84 | entry_size u32 | 必须 128 |
  | +88 | entries_crc u32 | CRC32(分区项数组) |

- 分区项（每项 128B）：`+0` 类型 GUID 16B（全 0 = 空项跳过）；`+16` 唯一 GUID；`+32` first_lba u64；
  `+40` last_lba u64；`+48` attributes u64；`+56` 名字 UTF-16LE 72B（去尾部 `\0`）。
- 代码里 `A.B.Start = first_lba`、`Count = last_lba - first_lba + 1`；
  解析时要求 `first_lba >= 6`、`last_lba >= first_lba`，分区名去重、`Lun` 合法。
  （另有 `A.b.a(bytes, lun)` 变体用于整包计划，允许 `userdata` 以"占位"形式出现；**动态 Root 一律用
  严格版 `A.b.A`**，不要在移植时混用。）
- 生成区域时统一 `Count` 个单位是 **4096 字节扇区**（`Sector = 4096`，所有 `Count*4096` 都按此换算）。
- CRC32 多项式 = 反射版 `0xEDB88320`（初始 `0xFFFFFFFF`，末尾取反），与 zlib `crc32` 一致。

#### 5.1.2 关键分区（四代 TB322FC，`root_system358.json` 布局片段）

| 分区 | Lun | Start | Count(4096B) | 字节数 |
|---|---|---|---|---|
| `misc` | 0 | 89992 | 256 | 1048576 |
| `super` | 0 | 90504 | 5767168 | 22 GiB |
| `vbmeta_system_a` | 0 | 5857672 | 16 | 65536 |
| `vbmeta_system_b` | 0 | 5857688 | 16 | 65536 |
| `metadata` | 0 | 5857704 | 16384 | 64 MiB |
| `userdata` | 0 | 5972392 | 变化 | |
| `abl_a` | 4 | 96518 | 256 | 1048576 |
| `abl_b` | 4 | 305024 | 256 | 1048576 |
| `boot_a` | 4 | 113318 | 24576 | 100663296 |
| `boot_b` | 4 | 321824 | 24576 | 100663296 |
| `vbmeta_a` | 4 | 137946 | 16 | 65536 |
| `vbmeta_b` | 4 | 346452 | 16 | 65536 |
| `vendor_boot_a` | 4 | 147530 | 24576 | 100663296 |
| `recovery_a` | 4 | 179850 | 25600 | 104857600 |
| `init_boot_a` | 4 | 205962 | 2048 | 8388608 |
| `dtbo_a` | 4 | 137962 | 8192 | 33554432 |
| `pvmfw_a` | 4 | 208026 | 256 | 1048576 |

五代/无极的分区名相同（另有 `efisp`；无极有 `abl_a/abl_b`），实际值以设备 GPT 为准，**禁止硬编码 Start**。

#### 5.1.3 生成文件名（Stage 内）与清理正则

| 代 | 文件名模式 |
|---|---|
| 通用 | `root_gpt_<lun>.bin`、`gpt<lun>` 相关 XML、`connection_probe.xml` |
| 四代 | `dynamic-gpt.xml`、`dynamic-source-<slot>.xml`、`dynamic-systems.xml`、`dynamic-program.xml`、`dynamic-verify.xml`、`dynamic-program-<slot>.xml`、`dynamic-verify-<slot>.xml`、`dynamic-slots.json`、`dynamic-build.json`、`dynamic-build-<slot>.json`、`dynamic-kernel.bin`、`dynamic-patched.bin`、`dynamic-unpatched.bin`、`compat_<分区名>.img`（如 `compat_boot_a.img`）、`root_<slot>_<分区名去后缀>.bin`（如 `root_a_boot.bin`）、`root_verify_<分区名>.img`、`loader.melf` |
| 五代 | `gen5_gpt.xml`、`gen5_preliminary.xml`、`gen5_source_<分区名>.img`、`gen5_fresh_gpt_<lun>.bin`、`gen5_root_init_boot.img`、`gen5_root_init_boot_b.img`、`gen5_root_efisp.img`、`gen5_build.json`、`gen5-layout.json`、`gen5_connection_probe.xml`、`gen5_efisp_program.xml`/`_verify.xml`、`gen5_init_boot[_b]_program.xml`/`_verify.xml`、`gen5_<tag>_program_check.json` |
| 无极 | `wuji_gpt.xml`、`wuji_preliminary.xml`、`wuji_source_<分区名>.img`、`wuji_fresh_gpt_<lun>.bin`、`wuji_root_abl.img`、`wuji_root_init_boot.img`、`wuji_root_init_boot_b.img`、`wuji_root_efisp.img`、`wuji-build.json`、`wuji-layout.json`、`wuji_connection_probe.xml` |
| 槽位 | `root_slot_read.xml`、`root_slot_fresh.xml`、`root_slot_current.xml`、`root_slot_backup_write.xml`、`root_slot_backup_verify.xml`、`root_slot_primary_write.xml`、`root_slot_primary_verify.xml`、`slot_<side>_request_<lun>.bin`、`slot_<side>_verify_<lun>.bin`、`slot_<side>_before_<lun>.bin`、`slot_<side>_fresh_<lun>.bin` |
| misc | `recovery_misc_read.xml`、`recovery_misc_write.xml`、`recovery_misc_verify.xml`、`recovery_misc_before.bin`、`recovery_misc_request.bin`、`recovery_misc_readback.bin` |

自动清理只删这些（正则，忽略大小写，`^...$` 全匹配）：

```
(?:wuji_source_[a-z0-9_]+\.img
 |wuji_root_(?:abl|init_boot|efisp)(?:_b)?\.img
 |wuji_(?:abl|init_boot|efisp)(?:_b)?_verify\.img
 |gen5_source_[a-z0-9_]+\.img
 |gen5_root_(?:init_boot|efisp)(?:_b)?\.img
 |gen5_(?:init_boot|efisp)(?:_b)?_verify\.img
 |image_\d+\.bin
 |verify_[a-z0-9_]+\.(?:img|bin)
 |full_verify_[a-z0-9_]+\.img
 |root_(?:[ab]_)?(?:boot|init_boot|abl|vbmeta)\.bin
 |root_verify_[a-z0-9_]+\.img
 |compat_[a-z0-9_]+\.img
 |dynamic-(?:kernel|patched|unpatched)\.bin
 |loader\.melf)
```

> 注意：`root_<slot>_<name>.bin` 只有 `boot/init_boot/abl/vbmeta` 四类会被清理；
> `slot_*.bin`、`recovery_misc_*.bin` 与全部 XML/JSON 都**保留**。

### 5.2 启动镜像格式与修补

#### 5.2.1 boot / init_boot 头（Android boot image header v4，小端）

| 偏移 | 长度 | 字段 | boot 要求 | init_boot 要求 |
|---|---|---|---|---|
| 0 | 8 | `magic` = `"ANDROID!"` | 必须 | 必须 |
| 8 | 4 | `kernel_size` u32 | >0（实际内核长度） | 必须 0 |
| 12 | 4 | `ramdisk_size` u32 | 必须 0 | >0 |
| 16 | 4 | `os_version` | 不校验 | 不校验 |
| 20 | 4 | `header_size` | 不校验 | 不校验 |
| 24 | 16 | `reserved[4]` | 不校验 | 不校验 |
| 40 | 4 | `header_version` u32 | **必须 4** | **必须 4** |
| 44 | 1536 | `cmdline[1536]` | 不校验 | 不校验 |
| 1580 | 4 | `signature_size` u32 | **必须 0**（boot 签名不支持） | 五代/无极为写入时清零 |
| 4096 | — | payload 起点 | kernel 从 4096 起 | ramdisk 从 4096 起 |

- `BH.B(boot)`：按上表校验 boot → 返回 `payload[4096 .. 4096+kernel_size]`。
- `BH.D(init_boot)`：校验 init_boot → 返回 `decompress(payload[4096 .. 4096+ramdisk_size])`。
- 设备镜像长度 = 分区 `Count*4096`（boot 100 MiB、init_boot 8 MiB、vbmeta 64 KiB、abl 1 MiB）。

#### 5.2.2 重建带 AVB 的镜像（`BH.A(原始镜像, 新内容, 分区名, out 尾部)`）

用于 boot（flag3 时）与 init_boot（四代 LKM，P_3=false）：

1. `padded = new byte[ceil(新内容.Length/4096)*4096]; copy(新内容)`。
2. `newVbmeta = Bg.a(BH.A(原始镜像)).A({ 分区名: padded }, null)`：
   - `BH.A(原始镜像)` = 提取原镜像内嵌 vbmeta（footer 的 `vbmeta_offset/vbmeta_size`）；
   - 用 padded 内容重算 hash 描述符并**重签**（5.3.5）；
3. 容量检查：`padded.Length + newVbmeta.Length > 原始镜像.Length - 4096` → 抛
   `"修补后镜像超过实际分区容量"`。
4. 组装：`out = new byte[原始镜像.Length]`；`copy(padded, 0)`；`copy(newVbmeta, padded.Length)`。
5. 更新 footer：取原始镜像最后 64 字节，改
   `+12 original_image_size = padded.Length`、`+20 vbmeta_offset = padded.Length`、
   `+28 vbmeta_size = newVbmeta.Length`；拷贝到 `out[out.Length-64 ..]`。
6. 返回 `out`（长度与原分区镜像一致，中间未用区域为 0）。

#### 5.2.3 init_boot LKM 修补（四代 4 参重载 `BH.A(init_boot, profile, modulePath=null, signOnly=false)`）

1. `list = C(D(init_boot))`：解压 ramdisk（5.2.5/5.2.6）+ 解析 CPIO（5.2.7）。
2. `old = list["init.real"]`；`init = list.Single("init")`（缺失即抛）。
3. 若 `old != null`（镜像已被别的方案打过补丁）：
   - `h = SHA256(init.Data)`；若 `h` **不**等于 `SHA256(BG.A("ksuinit"))` 且不等于 `SHA256(BG.A("sukiinit"))`：
     - 读内嵌 `dynamic_legacy_init.json`（5.5.7）；要求存在一条记录同时满足
       `image_sha256 == SHA256(整个 init_boot) && init_sha256 == h &&
        original_init_sha256 == SHA256(old.Data) && module_sha256 == SHA256(list["kernelsu.ko"].Data)`；
       否则抛 `"已有未知 init 修补，停止叠加修改"`；
   - 删除 `init` 条目、删除所有 `kernelsu.ko` 条目、把 `old.Name` 改回 `"init"`（即**还原**）。
4. 否则若列表里存在 `kernelsu.ko` → 抛 `"未知内核模块注入，停止修改"`。
5. 若 `profile.mode == "LKM"`（四代 KSU/SukiSU）：
   - `init` 改名为 `init.real`；
   - `ino = max(所有条目 Fields[0]) + 1`；
   - 在 `TRAILER!!!` 之前**依次**插入两条：
     | Name | Data 来源 | Fields（13 个 int） |
     |---|---|---|
     | `init` | `bin\dynamic-root\ksuinit`（KSU）或 `sukiinit`（SukiSU） | `{ino++, 33256, 0,0,1,0,0,0,0,0,0,0,0}` |
     | `kernelsu.ko` | `modulePath ?? bin\dynamic-root\ksu.ko` / `suki.ko` | `{ino++, 33188, 0,0,1,0,0,0,0,0,0,0,0}` |
   - 字段含义（newc 13 项）：ino, mode, uid, gid, nlink, mtime, filesize(序列化时覆写), devmajor,
     devminor, rdevmajor, rdevminor, namesize(序列化时覆写), check。`33256 = 0o100750`、`33188 = 0o100644`。
6. `cpio = A(list)`（5.2.7 序列化）。
7. 压缩：若 `init_boot.Length > 4098 && init_boot[4096] == 0x1F && init_boot[4097] == 0x8B`
   → **gzip** 压缩（与原文一致），否则 **LZ4 legacy frame** 编码（5.2.6）。
8. `header = init_boot[0..4096]`；`header[12..16] = ramdisk.Length`（u32 LE）。
9. `signOnly == true`（五代/无极路径）：要求 `modulePath != null && mode=="LKM" && ramdisk.Length <=
   init_boot.Length - 8192`，否则抛 `"五代 init_boot 修补容量或模式无效。"`；
   返回 `out = new byte[init_boot.Length]`，`out[0..4096)=header`、`out[4096..)=ramdisk`，
   其余全 0（**故意丢弃 AVB footer**）。
10. 否则（四代）：`return BH.A(init_boot, header || ramdisk, "init_boot", out _)`（5.2.2，重签 AVB）。

#### 5.2.4 五代/无极 init_boot 修补（3 参重载，内部 `P_3=true`）

`BH.A(bytes, profile, modulePath)`（五代，校验用 `BL.A`+`d`，错误前缀 `"五代"`）/
`BH.a(bytes, profile, modulePath)`（无极，校验用 `Bm.A`，错误前缀 `"无极"`）：

1. 入参校验：`bytes != null`、`8192 <= len <= 268435456`、`profile != null`、`mode=="LKM"`、
   `modulePath == BL.A(profile)`（或 `Bm.A(profile)`），否则抛 `"<前缀> init_boot 长度或配套修补方案无效。"`
2. 已有补丁状态检查（`BH.A(bytes, {ko 路径…})`）：
   - 无 `init.real` → 允许（返回 false）；
   - 有 `init.real` → `init` 必须是 `ksuinit`/`sukiinit` 之一且 `kernelsu.ko` 必须是已知 ko，
     否则抛 `"五代已有 init 修补不属于可识别的配套 LKM。"` / `"五代已有 LKM 版本未知，停止叠加修补。"`
3. 解析；`realInit = init.real ?? init`，必须是 AArch64 ELF：
   `len >= 64 && data[0]==0x7F && ASCII(data[1..4])=="ELF" && u16LE(data[18..20]) == 183`，
   否则抛 `"<前缀>原始 init 不是可核验的 AArch64 ELF，停止修补。"`
4. `out = BH.A(bytes, profile, modulePath, signOnly:true)`（5.2.3 第 5~9 步）；
   `Array.Clear(out, 1580, 4)`（清零 boot header v4 的 `signature_size`）。
5. 复验：重新解析 `out` 的 ramdisk：
   - `out.Length == bytes.Length`；
   - 已有补丁状态检查通过；
   - `init.real.Data == realInit.Data`；
   - `SHA256(init.Data) == SHA256(BG.A("ksuinit"|"sukiinit"))`；
   - `SHA256(kernelsu.ko.Data) == SHA256(modulePath)`；
   - 除 `init/init.real/kernelsu.ko` 外的条目，数量/顺序/名字/数据/13 字段**完全不变**；
   否则抛 `"<前缀>生成镜像中的原始 init 或管理器模块不匹配。"` / `"<前缀>修补意外改变其他 ramdisk 条目。"`
6. 返回 `out`（长度 = 原分区镜像，尾部（含 AVB footer 区域）为 0）。

#### 5.2.5 ramdisk 解压（`BH.b`）

1. 若 `len > 2 && data[0]==0x1F && data[1]==0x8B` → **gzip**：用 GZip 解压，解压后长度上限
   **33554432**（32 MiB），超限抛 `"gzip ramdisk 超出预算"`。
2. 否则必须 `u32LE(data,0) == 407642370`（`0x184C2102` = LZ4 legacy frame magic），
   否则抛 `"暂不支持此 ramdisk 压缩格式"`。
3. LZ4 legacy frame 解码：
   ```
   pos = 4
   while pos < len:
       blockLen = u32LE(data, pos); pos += 4
       if blockLen == 0: break
       if blockLen > len - pos: throw "LZ4 块越界"
       blockEnd = pos + blockLen
       blockStartOut = out.size()
       while pos < blockEnd:
           token = data[pos++]
           litLen = token >> 4
           if litLen == 15: do { b=data[pos++]; litLen += b } while (b == 255)   // 越界→"LZ4 截断"
           if litLen > blockEnd - pos: throw "LZ4 文字越界"
           copy literals
           if pos == blockEnd: break
           if pos+2 > blockEnd: throw "LZ4 偏移截断"
           offset = u16LE(data,pos); pos += 2
           if offset == 0 || offset > out.size() - blockStartOut: throw "LZ4 偏移无效"
           matchLen = (token & 0xF) + 4
           if (token & 0xF) == 15: do { b=data[pos++]; matchLen += b } while (b == 255)
           for i in matchLen: out.push(out[out.size() - offset])
           if out.size() > 33554432: throw "ramdisk 超出解压预算"
   ```
4. 返回解压后的 CPIO 字节流。

#### 5.2.6 ramdisk 压缩（`BH.c` = LZ4 legacy 编码）

```
out = u32LE(0x184C2102)
for off in 0 .. len step 8 MiB:
    n = min(8 MiB, len - off)
    blk = []
    blk.push( (min(n,15) << 4) )
    if n >= 15:
        for (k = n-15; k >= 255; k -= 255) blk.push(0xFF)
        blk.push(k)
    blk.append(data[off .. off+n])
    out += u32LE(blk.Length)
    out += blk
```

（即每个 8 MiB 块编码为"单个全 literal 序列"，没有 match。gzip 分支用 .NET `GZipStream`
默认压缩级别——**不要**期望与 Y700Remote 输出逐字节相同；校验口径只比较解析后的 CPIO 内容与
AVB hash 描述符，不比较压缩字节。）

#### 5.2.7 CPIO newc（`070701`）

- 条目头 110 字节：`"070701"` + 13 个 **8 位十六进制大写/小写均可** 的字段（解析用 `Convert.ToInt32(...,16)`）：
  `ino, mode, uid, gid, nlink, mtime, filesize, devmajor, devminor, rdevmajor, rdevminor, namesize, check`。
- 校验：`filesize >= 0`、`1 <= namesize <= 4096`、`110 + namesize <= 剩余长度`；
  `name = UTF8(bytes+110, namesize-1)`；`name` 不得以 `/` 开头、不得含 `..` 路径段；
  重复名字只允许"两边都是目录（`mode & 0xF000 == 0x4000`）且 filesize==0"。
- 数据起点 `align4(110 + namesize)`；下一条目 `align4(dataStart + filesize)`。
- 归档解析结束后，**最后一条必须是 `TRAILER!!!`**，否则抛 `"CPIO 缺少结束条目"` /
  `"CPIO 格式不支持"` / `"CPIO 条目无效"` / `"CPIO 路径或重复条目无效"`。
- 序列化：逐条重算 `filesize = Data.Length`、`namesize = UTF8(name).Length + 1`，
  其他 12 字段原样；写 `"070701" + 13×"%08x"` + name + `\0`，补齐到 4 字节，写 data，补齐到 4 字节；
  最后把整个归档补齐到 **512** 字节。

### 5.3 AVB（Android Verified Boot）结构、验签与重签

#### 5.3.1 AVB footer（镜像最后 64 字节）

| 偏移 | 长度 | 字段 |
|---|---|---|
| 0 | 4 | `"AVBf"` |
| 4 | 4 | version_major（当前 1） |
| 8 | 4 | version_minor（0） |
| 12 | 8 | `original_image_size`（被校验内容长度，**不含** footer/vbmeta） |
| 20 | 8 | `vbmeta_offset`（vbmeta 在镜像内偏移） |
| 28 | 8 | `vbmeta_size` |
| 36 | 28 | reserved |

因此：`BH.a(image)` = `image[0 .. footer.original_image_size]`（`footer` 从 `len-64` 起，字段在 `len-52`）；
`BH.A(image)` = `image[footer.vbmeta_offset .. +footer.vbmeta_size]`。
校验时要求 `len >= 64`、`image[len-64..len-60] == "AVBf"`，否则抛 `"启动镜像缺少 AVB footer"`。

#### 5.3.2 vbmeta image = Header(256) + Auth + Aux + Tail

| 偏移 | 长度 | 字段 | 代码用法 |
|---|---|---|---|
| 0 | 4 | `"AVB0"` | 必须 |
| 4 | 4 | required_libavb_version_major | |
| 8 | 4 | required_libavb_version_minor | |
| 12 | 8 | authentication_data_block_size | `Auth` 长度（≤4096） |
| 20 | 8 | auxiliary_data_block_size | `Aux` 长度（≤1048576） |
| 28 | 4 | algorithm_type | 0=none, 1=RSA2048-SHA256, 2=RSA4096-SHA256 |
| 32 | 8 | hash_offset | Auth 内 |
| 40 | 8 | hash_size | 签名时要求 32 |
| 48 | 8 | signature_offset | Auth 内 |
| 56 | 8 | signature_size | 签名时要求 512 |
| 64 | 8 | public_key_offset | Aux 内 |
| 72 | 8 | public_key_size | `8 + bits/4` → **1032**（RSA4096）/ **520**（RSA2048） |
| 80 | 8 | public_key_metadata_offset | 不校验 |
| 88 | 8 | public_key_metadata_size | 不校验 |
| 96 | 8 | **descriptors_offset** | Aux 内 |
| 104 | 8 | **descriptors_size** | |
| 112 | 8 | rollback_index | OS4 校验要求 0 |
| 120 | 4 | flags | OS4 校验要求 0 |
| 124 | 4 | reserved0 | |
| 128 | 48 | release_string | |
| 176 | 80 | reserved | |
| 256 | — | Auth 起点 | `Auth = [256, 256+authSize)` |
| 256+authSize | — | Aux 起点 | `Aux = [.., +auxSize)`，剩余为 `Tail`（原样保留） |

> ⚠️ 坑：网上很多旧资料把 80/88 写成 descriptors_offset/size——那是**旧版 libavb**。
> 本实现（以及 r3.2.3 处理的镜像）用的是**带 public_key_metadata 的现行布局**：descriptors 在 96/104。

#### 5.3.3 描述符（Aux 内，`descriptors_offset` 起，长度 `descriptors_size`）

通用头：`tag u64 LE` + `num_bytes_following u64 LE`；总长 `16 + n`，且 `n % 8 == 0`。
逐个行走，直到 offset == descriptors_size；越界/长度非法 → `"AVB 描述符无效"` / `"AVB 描述符越界"`。

tag 值：0 = property，1 = hashtree，2 = hash，3 = kernel_cmdline，4 = chain_partition。

**tag=2 hash 描述符**（代码使用的偏移，均相对描述符起点）：

| 偏移 | 字段 |
|---|---|
| 16 | image_size u64 |
| 24 | hash_algorithm[32]（ASCII，`"sha256"` + NUL 填充） |
| 56 | partition_name_len u32 |
| 60 | salt_len u32 |
| 64 | digest_len u32（必须 32） |
| 68 | flags u32 |
| 72 | reserved[60] |
| 132 | partition_name（UTF-8，不含 NUL） |
| 132+name_len | salt |
| 132+name_len+salt_len | digest(32) |

**tag=4 chain_partition 描述符**：

| 偏移 | 字段 |
|---|---|
| 16 | rollback_index_location u32 |
| 20 | partition_name_len u32 |
| 24 | public_key_len u32 |
| 28 | reserved[64] |
| 92 | partition_name |
| 92+name_len | 公钥 blob（AVB 格式，见 5.3.5） |

**tag=1 hashtree 描述符**（本流程不修改，但**必须能跳过**）：
`dm_verity_version@16, image_size@20, tree_offset@28, tree_size@36, data_block_size@44,
hash_block_size@48, fec_num_roots@52, fec_offset@56, fec_size@64, hash_algorithm@72(32B),
partition_name_len@104, salt_len@108, root_digest_len@112, flags@116, reserved[60]@120,
name@180, salt, root_digest`。

**tag=0 property 描述符**（`Bb.A` 用）：
`key_len u64@16, value_len u64@24, key@32, '\0', value@33+key_len, '\0'`。

#### 5.3.4 验签（`Bo.A(image, expectedKeySha256)`）

1. 读文件：若开头 4 字节不是 `"AVB0"` → 走 footer：要求 `len >= 64`、末尾 64 字节 `"AVBf"`，
   `vbmeta_offset = footer+20`、`vbmeta_size = footer+28`；要求
   `vbmeta_offset >= 0 && vbmeta_size >= 256 && vbmeta_offset <= len - 64 - vbmeta_size`，
   否则抛 `"AVB footer 范围错误"`。`vbmeta` 起点 = `vbmeta_offset`。
2. 读 256 字节头，校验 `"AVB0"`；`authSize=u64@12`、`auxSize=u64@20`、`alg=u32@28`；
   要求 `alg ∈ {1,2}`、`0 < authSize <= 4096`、`0 < auxSize <= 1048576`、`256+authSize+auxSize <= vbmeta_size`。
3. `pub = Aux[pubkey_offset(64) .. +pubkey_size(72)]`；`SHA256(pub)` 必须等于 `expectedKeySha256`
   （小写 hex），否则抛 `"启动链公钥不匹配"`。
4. `bits = u32LE(pub, 0)`；要求 `bits == (alg==1 ? 2048 : 4096)` 且 `pub.Length == 8 + bits/4`
   （= 8 + 模数 + rr），否则抛 `"AVB RSA 公钥格式错误"`。
5. `h = SHA256(header(256) || Aux)`；要求 `u64@40 == 32`、`u64@56 == bits/8`、
   且 `Auth[hash_offset(32) .. +32] == h`，否则抛 `"AVB 摘要不一致"`。
6. `sig = Auth[signature_offset(48) .. +bits/8]`；RSA 公钥 = `{Modulus: pub[8 .. 8+bits/8],
   Exponent: 0x010001}`；`VerifyHash(h, SHA256, sig)` 失败 → 抛 `"AVB RSA 签名无效"`。

> 注意：`Bo.A` 只做**结构 + 签名**校验；"分区内容是否匹配描述符"由 `Bg.A(dict, null)` 另行计算
> （见 5.3.6），二者必须都做。

#### 5.3.5 重签（`Bg.A(hashes, keyMap)`，输出长度 = 输入长度）

1. 遍历描述符：
   - tag=2 且 `partition_name ∈ hashes`：要求 `hash_algorithm == "sha256"` 且 `digest_len == 32`
     （否则抛 `"不支持的 AVB 哈希算法"`）；取 `salt`，`digest = SHA256(salt || hashes[name])`；
     `u64@16 (image_size) = hashes[name].Length`；写回 digest；记入 `seen`。
   - tag=4 且 `partition_name ∈ keyMap`：要求 `public_key_len == keyMap[name].Length`（否则抛
     `"AVB 链公钥长度不同"`）；覆盖公钥；记入 `chains`。
   - tag=1/3 忽略。
2. 完整性：`hashes` 中每个分区、`keyMap` 中每个分区**都必须**被匹配到，否则抛
   `"AVB 缺少待更新的分区描述符"`。
3. 签名：
   - `alg = u32@28`；若 `alg == 0`：要求 `Auth.Length == 0`，否则抛 `"无签名 AVB 头包含认证数据"`；**不签名**。
   - 若 `alg != 0`：要求 `alg == 2 && u64@40 == 32 && u64@56 == 512`，否则抛
     `"动态签名不支持此算法"`；
     用 `aosp-test-avb.xml`（RSA 4096 私钥，`PersistKeyInCsp=false`）：
     - `blob = AVB 公钥 blob`（5.3.5.1）；要求 `SHA256(blob) == TEST` 且 `u64@72 == blob.Length`
       （否则抛 `"公开 AOSP 测试密钥不匹配"`）；
     - 覆盖 `Aux[pubkey_offset .. +blob.Length] = blob`；
     - `h = SHA256(Header || Aux)`；`Auth[hash_offset..+32] = h`；
     - `sig = RSA-SHA256-PKCS1(h)`；`Auth[signature_offset..+512] = sig`。
4. 返回 `Header || Auth || Aux || Tail`。

**5.3.5.1 AVB 公钥 blob（RSA）**

```
blob = u32be(bits) || u32be(n0inv) || modulus(bits/8, big-endian) || rr(bits/8, big-endian)
bits   = 4096（GitHub aosp-test 密钥固定 4096）
n0inv  = (-(n^-1 mod 2^32)) mod 2^32
rr     = 2^(2*bits) mod n          // 即 2^8192 mod n
```

参考 C# 实现（等价逻辑，可直接照抄到 C++ boost::multiprecision / OpenSSL BN）：

```
u32 n_low = be32(modulus 的最后 4 字节)
u32 inv = 1
repeat 5 times: inv = inv * (2 - n_low * inv)      // u32 回绕
n0inv = 0 - inv
```

**5.3.5.2 签名密钥来源**：`<Base>\bin\dynamic-root\aosp-test-avb.xml`，.NET `RSACryptoServiceProvider.FromXmlString`
格式（`<RSAKeyValue><Modulus>base64</Modulus><Exponent>AQAB</Exponent><P>…`），**4096 位、指数 65537**。
C++ 移植：解析该 XML（base64 大端无符号整数）→ 组 RSA 私钥。其公钥 blob 的 SHA256 必须等于：

```
TEST = 7728e30f50bfa5cea165f473175a08803f6a8346642b5aa10913e9d9e6defef6
OEM  = 7b34b55104c8f0f48ae3763b1b20990aa9f8f5f0dffb838d7e31ef506c819281   （只用于识别，无私钥）
```

#### 5.3.6 描述符内容校验（`Bg.A(dict, skip)` 的另一重载）

对每个 tag=2：`name` → 必须能从 `dict` 取到文件；用该文件的 **前 `image_size` 字节** 计算
`SHA256(salt || content)`，与描述符 digest 比对 → 不一致抛
`"整包 AVB 哈希与基准不一致：<分区>"`（`Bo.A` 内部；见 2.4 第 4 步）。
对每个 tag=4：用描述符内公钥对 `dict[name]` 做 5.3.4 的全套验签 → 失败抛
`"启动链公钥不匹配"`。

### 5.4 资源清单（内嵌 JSON，逐字节校验：长度 + SHA256）

> 所有 `<...>` 均为 小写 hex SHA256。任何一项不符即中止（动态 Root 不做"缺文件降级"）。

#### 5.4.1 `dynamic_root_tools.json`（四代，`bin\dynamic-root\`，13 项）

| 文件 | 长度 | SHA256 |
|---|---|---|
| `aosp-test-avb.xml` | 3219 | `7fd927c893e0e1fd7c89d3ec6e9303b82ccec149cfd2480d4386f65452064811` |
| `apatch.apk` | 6569091 | `f1986f9a9c3b2b2d5ca09aa6b9ef24226fef662f8faf5677ce1447ffcae68590` |
| `kpimg` | 190816 | `8f472d389d00f11c2d34c7059e1df8d580b9cb7d8c9f99b70877801b52992e2a` |
| `kptools.exe` | 772057 | `7f77e10da77d71ae27f5712482e984adc2a10f45f81aa3937c5c1ac17c56bcfd` |
| `ksu.apk` | 13637206 | `b4a059ace71de2fa65cc7f12b1c58d55fc23ab25e057ee4230ce779742abe450` |
| `ksu.ko` | 330664 | `e57ce23de951be6b0dee5030f6724322fed126aa4af71828994437bfb0bb61ad` |
| `ksuinit` | 603008 | `365c66e5435a9ecdb3dbb23ceda2d9253568defeee3682af95220087094eff5d` |
| `msys-2.0.dll` | 3367041 | `cfe7bd8e8b36b851bdf788b95dd2b2a0beec5ebf83b579fdec480445f5919545` |
| `msys-z.dll` | 91648 | `f548bb1632160282c3853415182d695c655d0eb7c12aa42a0538161898694b6f` |
| `suki.apk` | 14084162 | `4ca9810e6355fbff0bbe4bf5ce159808e64a40d85987a11894030cd990a6bdf3` |
| `suki.ko` | 327520 | `fc57ff64d6e5a0c7dc05bc7f2d0f7b42bc830a4e3f7efd58fa306f05e86bb9c5` |
| `sukiinit` | 607360 | `b49fff3252cdcd14bf80472becbd96c4f17028a632b364e8d455d335b94f1345` |
| `test-abl.bin` | 1048576 | `c086aba52332a213256f5234a332e37eb3437a2ced1f3fbe75bde1847b1f865a` |

`BG.A()` 在四代流程每次运行开始时整体校验（失败 `"内置动态 Root 工具缺失或损坏：<name>"`）。
`BG.A(name)` 只允许纯文件名（含 `/ \ : ..` 一律抛 `"修补工具路径无效"`）。

#### 5.4.2 `gen5_resources.json`（五代，`bin\gen5-root\`，23 项，`Count >= 20` 才通过）

| 文件 | 长度 | SHA256 |
|---|---|---|
| `2.0.02.083/multi_image.mbn` | 12088 | `eee2e640631aca715335db325ef0c905f52378b03f6cd2bfddea135934cb388c` |
| `2.0.02.083/multi_image_qti.mbn` | 12088 | `a98c7ae167f5d0daf947dc707e3c3679ea438f30ea6ebc510edf15655a14d223` |
| `2.0.02.083/prog_firehose_ddr.elf` | 315384 | `85f3b1de0b957c073f7032f571ec70450357d4bb6cf95f2727018962b25850aa` |
| `2.0.02.083/qsahara_device_programmer.xml` | 564 | `433749ae084aa0f1b4016b29619b0b0c377d4b2cd22d8a48b423ca6d9cbc83ca` |
| `2.0.02.083/sequencer_ram.elf` | 4864 | `d7dc67ddd77332e558d14b7acb82bc42e1be66a07786403c96b655f46d019636` |
| `2.0.02.083/signed_firmware_soc_view.elf` | 203840 | `3a225237f38e3d75610ad2efff6f015bb4e7a7d4164488ec99c7dfbca3069404` |
| `2.0.02.083/tme_config.elf` | 43760 | `f9b6691bbf5826709c013a51010a011792e80ad725e678c39d9d87a86e0ffd5a` |
| `2.0.02.083/xbl_config_devprg.elf` | 180928 | `9ac2e9c73aed84364d9bd57ab4db1c125c4a3081b9af2e5abba03a2de664cbf6` |
| `2.0.02.083/xbl_sc.elf` | 1174496 | `2507784efd8d7a99fb2834378d0e9a9aa2d53b17b998ea11c7d263480a653da4` |
| `2.0.11.043/multi_image.mbn` | 12088 | `9dd679f3b38e59af6a7e22598ed85a1918cad41a0af84eac2c33e1b02d6166f8` |
| `2.0.11.043/multi_image_qti.mbn` | 12088 | `a98c7ae167f5d0daf947dc707e3c3679ea438f30ea6ebc510edf15655a14d223` |
| `2.0.11.043/prog_firehose_ddr.elf` | 315384 | `109338f05b2597b1238f8b724f400f6753a393f6d84c5c534ff36294bbc2da3e` |
| `2.0.11.043/qsahara_device_programmer.xml` | 564 | `433749ae084aa0f1b4016b29619b0b0c377d4b2cd22d8a48b423ca6d9cbc83ca` |
| `2.0.11.043/sequencer_ram.elf` | 4864 | `d7dc67ddd77332e558d14b7acb82bc42e1be66a07786403c96b655f46d019636` |
| `2.0.11.043/signed_firmware_soc_view.elf` | 203840 | `dbfdf2602cadb02fe8272abbce55f3f804ad1e98a8481586bf40fa1cbe2960e3` |
| `2.0.11.043/tme_config.elf` | 43760 | `91f17966306617d1a47336ada238865d4faea014a12edc92f08ea79a773e667a` |
| `2.0.11.043/xbl_config_devprg.elf` | 180928 | `199e60752d9f0db398bbc3524839a627f3ae32ab47fb58b90df124b3e0affbbb` |
| `2.0.11.043/xbl_sc.elf` | 1174496 | `5d277384cac8fb1512562028ca30c67b2314810ad26b2546a6c8653119a056d4` |
| `efisp.efi` | 819200 | `efaee06c95adb8fbd0539c646847ada01959339851d33cc1acfdb54e617687d4` |
| `ksu-android16-6.12.ko` | 404928 | `7e25d68419d08535d35e3630d9f0ff1a08e97a7026d36e878991eecb13554d9f` |
| `suki-android16-6.12.ko` | 390480 | `0410c3b9112e9930f6434cdc4a6c354af1636e6fa0a948b063fd42706609046f` |
| `tools/fh_loader.exe` | 481280 | `22507a0b28c2b4fb4fac227f06d8a504afc1ceeb7173920f9da7379f73bc5dba` |
| `tools/QSaharaServer.exe` | 214016 | `f1274519d963995bb67bbf6394583b42c2b9182572fcb33b450bb818dc838dbd` |

另外 `BL.A()` 还校验 `efisp.efi` 结构：`len == 819200`、SHA 如上、
`e_lfanew = i32LE(data,60)` 满足 `64 <= e_lfanew <= len-96`、`data[e_lfanew..+4] == "PE\0\0"`、
`u16LE(e_lfanew+4) == 0xAA64`（ARM64）、`u16LE(e_lfanew+24) == 0x020B`（PE32+）、
`u16LE(e_lfanew+24+68) == 10`（Subsystem = EFI Application）。失败文案
`"五代 EFI 文件长度、架构或校验不符。"`；资源缺失/哈希错文案 `"五代资源缺失或校验失败：<name>"`。

#### 5.4.3 `wuji_resources.json`（无极，`bin\wuji-root\`，15 项，`Count == 15` 才通过）

| 文件 | 长度 | SHA256 |
|---|---|---|
| `abl.img` | 1048576 | `8c23d4fdca37a9e49f01721242564176dd245fc286a02ae49083c6cdda7a2a7b` |
| `efisp.efi` | 200704 | `be36de1232a1f57863de68b6f4f4ed3259513db6c80db96691898f83238b6239` |
| `ksu-android16-6.12.ko` | 404928 | `7e25d68419d08535d35e3630d9f0ff1a08e97a7026d36e878991eecb13554d9f` |
| `multi_image.mbn` | 12088 | `895989f0c14e56905fa44e94264936474dcf01575b6853a48f10d1e5c3f62396` |
| `multi_image_qti.mbn` | 12088 | `a98c7ae167f5d0daf947dc707e3c3679ea438f30ea6ebc510edf15655a14d223` |
| `prog_firehose_ddr.elf` | 315384 | `1bde8d021431e40a25ce518b258933abba19262c7c382235db035000e2d521cc` |
| `qsahara_device_programmer.xml` | 564 | `433749ae084aa0f1b4016b29619b0b0c377d4b2cd22d8a48b423ca6d9cbc83ca` |
| `sequencer_ram.elf` | 4864 | `d7dc67ddd77332e558d14b7acb82bc42e1be66a07786403c96b655f46d019636` |
| `signed_firmware_soc_view.elf` | 203840 | `1afac0cae6a5fbe03b1f033d82d49b67b34b41556f26b370c4863b93b0e42c6b` |
| `suki-android16-6.12.ko` | 390480 | `0410c3b9112e9930f6434cdc4a6c354af1636e6fa0a948b063fd42706609046f` |
| `tme_config.elf` | 43760 | `051127cebd9def6a7f9160f86fcd561a875b33904c09a83dcec16287786371fa` |
| `xbl_config_devprg.elf` | 185100 | `6ca168de7319e7cff3ac0cf02ad940e8c8fc7e03144ac59c9f05fad27e1cb66b` |
| `xbl_sc.elf` | 1182688 | `138dcf8943db0e75835544eac05a4c0dfd0b29dd385c5f6e6132c4b892236239` |
| `tools/fh_loader.exe` | 481280 | `22507a0b28c2b4fb4fac227f06d8a504afc1ceeb7173920f9da7379f73bc5dba` |
| `tools/QSaharaServer.exe` | 214016 | `f1274519d963995bb67bbf6394583b42c2b9182572fcb33b450bb818dc838dbd` |

结构校验：
- `efisp.efi`：`len == 200704`、SHA 如上、`e_lfanew ∈ [64, len-96]`、`"PE\0\0"`、
  `u16LE(+4) == 0xAA64`、`u16LE(+24+68) == 10`（不要求 PE32+ magic）。
- `abl.img`：`len == 1048576`、SHA 如上、`data[0]==0x7F && "ELF"@1`、`data[4]==1`（ELF32）、
  `data[5]==1`（小端）、`u16LE(18) == 40`（EM_ARM）。

#### 5.4.4 管理器 profile（`BG.a(packageName)`，三代共用）

| package_name | id | mode | label | version_code | apk / 内核材料 |
|---|---|---|---|---|---|
| `me.weishu.kernelsu` | `dynamic_ksu` | `LKM` | `KernelSU 3.3.1 · LKM` | 32680 | `ksu.apk`；四代 `ksu.ko`/`ksuinit`，五代/无极 `ksu-android16-6.12.ko` |
| `com.sukisu.ultra` | `dynamic_suki` | `LKM` | `SukiSU 4.2.0 · LKM` | 40900 | `suki.apk`；四代 `suki.ko`/`sukiinit`，五代/无极 `suki-android16-6.12.ko` |
| `me.bmax.apatch` | `dynamic_apatch` | `APatch` | `APatch 11224` | 11224 | `apatch.apk`；`auth_mode="official-signature-uid"`；仅四代 |

`aW` 还带 `system_id`（四代由 `Bu.A` 匹配当前系统；五代 `gen5_dynamic`、无极 `wuji_dynamic`）、
`files[]`（预置资源清单，动态 Root 不用）、`placeholder`、`restore_original`、`HasManager`。
`BG.a` 对未知包名抛 `"未选择支持的管理器。"`

#### 5.4.5 其它内嵌 JSON（只列动态 Root 用到的）

| 资源 | 用途 |
|---|---|
| `dynamic_trust.json` | `{"abl_sha256":[3 个 ABL 哈希]}`，见 5.5.2 |
| `dynamic_restore.json` | 44 条内核字节还原记录（唯一 input 哈希 + 唯一 output 哈希 + length），见 5.5.6 |
| `dynamic_legacy_init.json` | 1 条历史 LKM 补丁白名单，见 5.5.7 |
| `gen5_resources.json` / `wuji_resources.json` / `dynamic_root_tools.json` | 5.4.1~5.4.3 |
| `root_hyperos4.json` | OS4 布局（112 分区）+ 9 条 compat 白名单，见 5.5.1 |
| `root_system358.json` | 四代布局锚点与 `BA.A()` 元数据（112 分区 + 8 条 compat） |

### 5.5 各类验证规则

#### 5.5.1 HyperOS 4 v1「OS4」底层（`BN`）

常量：`BN.Id = "hyperos4v1"`；`DynamicAblHash = 64fbd81f56e466802ff388ce064ac25cd13352d8bda93efae061a295bf774d84`；
`OwnerVendorHash = 311cbe47535d4fb1bcaad9c0d2808d97a132250b95f11ae30064ab9506591b51`；
`vendor_boot` 长度必须为 `100663296`。

- `BN.A(path)`：文件存在且 SHA256 == `DynamicAblHash` → 该 ABL 是 OS4。
- `BN.A(dict)`（**OS4 证明**，执行器在 `RequiresHyperOs4Proof` 时逐槽调用）：
  1. `vendor_boot` 存在、`len == 100663296`、SHA256 == `OwnerVendorHash`，否则返回 false；
  2. `vbmeta` 必存在（缺失抛 `"OS4 底层核验缺少分区：vbmeta"`）；
     `Bo.A(vendor_boot, TEST)` 与 `Bo.A(vbmeta, TEST)`（两者都必须 test-key 签名）；
  3. 解析 vendor_boot 内嵌 vbmeta，用其 `vendor_boot` 描述符校验 vendor_boot 文件；
  4. 解析 vbmeta：要求 `flags(u32@120) == 0`、`rollback_index(u64@112) == 0`；
     hash 描述符分区名排序后必须恰为 `{dtbo, init_boot, pvmfw, vendor_boot}`；
     chain 描述符分区名排序后必须恰为 `{boot, recovery, vbmeta_system}`；
     否则抛 `"OS4 配套 vbmeta 的完整启动链描述符不匹配。"`
  5. vbmeta 中 `vendor_boot` 的 hash 描述符**原始字节**必须与 vendor_boot 内嵌 vbmeta 的
     vendor_boot 描述符**逐字节相同**，否则抛 `"OS4 配套 vbmeta 与实际 vendor_boot 描述符不一致。"`
  6. 然后 `chain.A(dict, null)` + `chain.A(dict)` 全链校验；通过返回 true。
- `BN.a(dict)`（**OS4 六分区白名单**，`BN.A(dict)` 返回 true 后调用）：
  依次检查 `{abl, vbmeta_system, vendor_boot, recovery, dtbo, pvmfw}`：
  - 缺失/文件不存在 → 抛 `"OS4 底层核验缺少分区：<name>"`；`vendor_boot` 若已在 `BN.A(dict)` 通过则跳过；
  - 从 `root_hyperos4.json` 取 `compatible[partition+"_a"].allowed[]`，要求存在一项
    `allowed.length == 文件长度` **或** `文件长度 == 该分区 Count*4096`，且
    `SHA256(文件前 allowed.length 字节) == allowed.sha256`；否则抛
    `"OS4 实际启动链不匹配：<name>，未授权刷写。"`
  - 白名单（`root_hyperos4.json` compatible，9 项；动态 Root 只用前 6 个分区名对应的条目）：

    | 分区 | allowed（名称 / 长度 / sha256 前缀） |
    |---|---|---|
    | `abl_a` | `root_profiles/hyperos4v1/source/abl.img` / 1048576 / `64fbd81f56e466802ff388ce064ac25cd13352d8bda93efae061a295bf774d84` |
    | `vendor_boot_a` | `hyperos4_source/vendor_boot.img` / 100663296 / `61551e9ddd53f733b0ab778fe263b3f6b6215010294995b463da98c824ab6896` |
    | `vbmeta_system_a` | `hyperos4_source/vbmeta_system.img` / 1920 / `1872522c3a1d018d7e4cc476a0f9bc0a5c164b01ae0fc452f8d7bd3eba8dbbb8` |
    | `recovery_a` | `hyperos4_source/recovery.img` / 104857600 / `7eacea03d6847e159632ff2f09de3161fbb6801b4c0bec733ca315312345b3f4` |
    | `dtbo_a` | `hyperos4_source/dtbo.img` / 33554432 / `d50e710b4748343bfe69714c5fa90cc6277f88b80104bd122f84fc1472157a71` |
    | `pvmfw_a` | `hyperos4_source/pvmfw.img` / 1048576 / `f29d5f852e2dae0907f7a6cb300ee5f8bda8cfb14e0f53c719665c89ef432571` |
    | `boot_a`、`init_boot_a`、`vbmeta_a` | 仅 prebuilt profile 路线使用（动态 Root 不校验） |

  `BN.A()` 自身还会校验元数据完整性：`id=="hyperos4v1"`、`profile_ids.Length==5`、
  `compatible.Length==9` 且分区名去重后 9 个，否则抛 `"HyperOS4 v1 启动链元数据不完整。"`

#### 5.5.2 四代 ABL 信任白名单（`dynamic_trust` + `BK` + `Bk`）

`dynamic_trust.json`：

```json
{"abl_sha256":[
  "e7062378a1fe977df95341e5d3023dd510cffb283b11902a7cdbe74ba3e43885",
  "890fbb34a96ada40fd02539dacaa63ea9e2bfeba922cf49968f480582541b172",
  "c086aba52332a213256f5234a332e37eb3437a2ced1f3fbe75bde1847b1f865a"]}
```

- `BK.A(dict)`（ABL+vbm_system 成对白名单 #1）：`abl` 长度 1048576 且 SHA ==
  `bae0d9fe40ab05348d2d756679875d4fe4aa02f146c87b670e98c778db252896`，
  `vbmeta_system` 长度 65536 且 SHA == `91cc44a5c1e584f10bac042989760c1dfa468d1bf60a174300cdfbe77a06300a`。
- `Bk.A(dict)`（成对白名单 #2）：`abl` SHA == `811489f0cefb662bccf91a89d2b50187cc1e8fb949486421fe19f820981ecae0`，
  `vbmeta_system` SHA == `5d71d9f1384c6ec719c66caf01e28c7cd7569711bad70e8e0daf369c4755a2e1`。
- 判定顺序（2.4 第 11 步）：`abl 哈希 ∈ dynamic_trust` **或** `BK.A` **或** `Bk.A` → 视为 ABL 兼容，
  允许写 `test-abl.bin`；否则要求 `StockSigning != null` 且用 5.5.5 的平台证明兜底。

#### 5.5.3 原系统签名识别（`Bb.A(facts)`）与 legacy 阈值

- 返回 `null` 的条件（= 不走"官方原系统"分支）：facts/Identity 为空；`!Identity.Supported`；
  `OtherLenovoModel`；`HyperOsHint`；或存在任一非空属性
  `ro.build.version.opporom` / `ro.build.version.oplusrom` / `ro.mi.os.version.name` / `ro.miui.ui.version.name`。
- 版本提取：`Fingerprint` 匹配
  `(?:^|[/_\s])ZUXOS[_-](\d{1,4}\.\d{1,4}\.\d{1,4}\.\d{1,4})(?=[_/:\s]|$)`（忽略大小写）：
  - 0 个匹配 → 返回 `null`（不是可识别的原系统）；
  - >1 个**去重后**仍多个 → 抛 `"四代原系统指纹存在多个版本，停止自动签名。"`；
  - 版本必须能 `Version.TryParse` 且四段齐全，否则抛 `"原系统版本号不完整。"`；
  - `BuildDisplay + " " + BuildIncremental` 中所有 `\d{1,4}\.\d{1,4}\.\d{1,4}\.\d{1,4}` 必须都等于该版本，
    否则抛 `"四代原系统版本属性冲突，停止自动签名。"`
- `Legacy = (version < 1.5.10.183)`（`Version.CompareTo`，按 4 段比较）。
- `Summary`：`"四代原系统 <Firmware> · " + (Legacy ? "原 ABL 保留，启动镜像直接签名" : "新版签名，配套 ABL 与 AVB")`。
- `Bb.A(dict)`（签名系统属性校验）见 2.4 第 9 步；错误文案
  `"原系统签名缺少 vbmeta_system。"` / `"系统签名属性长度无效。"` / `"签名系统指纹不属于四代原系统。"` /
  `"Android 识别版本与所选槽位的签名系统版本不符；未开始刷写。"`

`Bb.A(legacy, bootChanged)` 决定**写入分区集合**：

| legacy | bootChanged | 写入分区（相对每槽） |
|---|---|---|
| false | 任意 | `boot, init_boot, vbmeta, abl` |
| true | false | `init_boot, vbmeta` |
| true | true | `boot, init_boot, vbmeta` |

`Bb.A(Bp, list, legacy, bootChanges)` 校验：`list` 的 `Name` 排序后必须等于
`{ A(legacy, bootChanges[target]) 加 "_"+target | target ∈ Slots.Targets }` 排序，否则抛
`"Root 写入分区与本次原系统签名分路不符。"`；`bootChanges` 的键集必须等于 Targets
（否则 `"Root 各槽生成记录不完整。"`）。

#### 5.5.4 五代/无极 GPT 与分区约束

- 五代必需分区（各 1）：见 3.3 第 7 步；`efisp.Count*4096 >= 819200`。
- 无极必需分区（各 1）：见 4.3 第 7 步；`efisp.Count*4096 >= 200704`；`abl_*.Count*4096 == 1048576`。
- 两者都要求 `misc.Lun == 0`（否则不允许 `--reset` 的启动标记写法）。
- 每 LUN 内分区按 Start 排序后必须满足 `Count != 0`、`Start + Count` 不溢出、与前一项不重叠。

#### 5.5.5 ABL 平台证明（`BC.A(设备abl, test-abl.bin)`）——**没有白名单时的兜底**

对两个文件各做一遍"ABL 容器解析"，然后要求 **ELF 头（前 52 字节）、签名元数据（`metadata`）、
中间证书、根证书** 四段完全一致（`cert[1]`、`cert[2]` 与 header/metadata）；不一致即抛
`"ABL ELF 平台头与配套引导不一致。"` / `"ABL 签名平台/回滚元数据与配套引导不一致。"` /
`"ABL 中间证书不属于已核验平台。"` / `"ABL 根证书不属于已核验平台。"`

单个 ABL 容器解析（`BC.A(path)`）要点：

1. `len == 1048576`；`data[0..7] == 7F 45 4C 46 01 01 01`（ELF32、小端、版本1）；
   `e_phoff(u32@28) == 52`；`e_phentsize(u16@42) == 32`；`e_phnum(u16@44) == 3`
   （失败文案 `"ABL 不属于已核验的 ELF32 三段格式。"`）。
2. 3 个程序头（各 8 个 u32，起点 52 + i*32）：
   - ph0：`p_type=0`、`p_offset=0`、`p_filesz=148`、`p_memsz=117440512`；
   - ph1：`p_type=1`（PT_LOAD）、`p_offset=4096`、`p_vaddr=p_paddr=0x9FA00000`（2678063104）、
     `p_filesz==p_memsz!=0`、`p_flags=7`、`p_align=4096`；
   - ph2：`p_type=0`、`p_filesz=33554432`、`p_offset % 4096 == 0`、`ph1.p_offset+ph1.p_filesz <= ph2.p_offset`；
   失败文案 `"ABL 平台段布局未适配。"`
3. `a2 = ph2.p_offset`；`num = a2 + ph2.p_filesz`；`data[num..]` 必须全 0
   （否则 `"ABL 签名区或分区填充无效。"`）。
4. 在 `a2` 处读 10 个 u32：`[0]=0,[1]=7,[2]=24,[3]=0,[4]=224,[5]=144,[6]=0,[7]=0,
   [8]∈[72,128],[9]<=65536`（失败 `"ABL 签名元数据格式未适配。"`）。
   `num2 = a2 + 40 + [2] + [3] + [4]`（= a2+288）；`num3 = num2 + 144`；`num4 = num3 + [8]`；
   要求 `num4 + [9] == num`。
5. `SHA384(data[0..148]) == data[num2..num2+48]`（"ABL ELF 头哈希不符。"）；
   `SHA384(data[4096 .. 4096+ph1.p_filesz]) == data[num2+48..num2+96]`（"ABL 载荷哈希不符。"）；
   `data[num2+96..num2+144]` 必须全 0（"ABL 哈希段占位不符。"）。
6. 从 `num4` 起连续解析 3 个 DER `SEQUENCE`（长度范围到 `num`），剩余字节必须全 `0xFF`
   （"ABL 证书链格式无效。" / "ABL 证书链填充无效。"）。
7. 证书链验证：`cert0.issuer == cert1.subject`、`cert1.issuer == cert2.subject`、`cert2` 自签
   （"ABL 证书颁发者不匹配。"）；`cert0` 的签名算法 OID 必须是
   `1.2.840.10045.4.3.3`（SHA384）或 `1.2.840.10045.4.3.2`（SHA256），否则
   `"ABL 证书签名算法未适配。"`；用 `cert0` 公钥对 `data[a2..num3]`（即 metadata 头 + 签名区前半）
   做 ECDSA 验签（"ABL 原始签名校验失败。"）。
8. 返回 `{ Header = data[0..52], Metadata = data[a2..num2], Certificates = [cert0, cert1, cert2] }`。

> DER/ECC 细节：公钥 OID `1.2.840.10045.2.1`（`06 07 2A 86 48 CE 3D 02 01`）；
> 曲线 `prime256v1` = `06 08 2A 86 48 CE 3D 03 01 07`（32 字节，CNG blob magic `827540293`）、
> `secp384r1` = `06 05 2B 81 04 00 22`（48 字节，magic `861094725`）；
> ECDSA DER 签名的 r/s 必须先做"去前导 0"再左补零到固定宽度（`BC.a(der, width)`）。
> **移植建议**：这条路径只在"ABL 既不在白名单、又不是 OS4、又不是 legacy"时才会走到；
> C++ 里可以用 OpenSSL `ECDSA_verify` + 自写最小 DER 解析器（约 200 行）。

#### 5.5.6 `dynamic_restore.json`（kptools 还原后的精确字节修补）

字段：`input_sha256 = 748d851802c4aa122885a40b53fd83f733fd5e5a4210fdbba4b95d2a7a1bc90c`、
`output_sha256 = 55d1056dd3d11e8cb5ab069a6ccb041731a5d03daadcca6d611fe1f8b3952b05`、
`length = 36731392`、`patches` 共 44 条（必须恰好 44）。每条 `{offset, before, after}`。

44 条全部是成对出现（`offset` 与其 `+1`），语义 = 还原 ARM64 PAC 指令：

| offset | 原位 → 目标 | offset | 原位 → 目标 |
|---|---|---|---|
| 15378660 | 0x1F → 0x3F | 15378661 | 0x20 → 0x23 |
| 15378968 | 0x1F → 0xBF | 15378969 | 0x20 → 0x23 |
| 15379008 | 0x1F → 0x3F | 15379009 | 0x20 → 0x23 |
| 15379692 | 0x1F → 0xBF | 15379693 | 0x20 → 0x23 |
| 15379848 | 0x1F → 0x3F | 15379849 | 0x20 → 0x23 |
| 15380240 | 0x1F → 0xBF | 15380241 | 0x20 → 0x23 |
| 15380280 | 0x1F → 0x3F | 15380281 | 0x20 → 0x23 |
| 15380548 | 0x1F → 0xBF | 15380549 | 0x20 → 0x23 |
| 15380560 | 0x1F → 0x3F | 15380561 | 0x20 → 0x23 |
| 15380864 | 0x1F → 0xBF | 15380865 | 0x20 → 0x23 |
| 15380936 | 0x1F → 0x3F | 15380937 | 0x20 → 0x23 |
| 15381440 | 0x1F → 0xBF | 15381441 | 0x20 → 0x23 |
| 15381660 | 0x1F → 0x3F | 15381661 | 0x20 → 0x23 |
| 15381848 | 0x1F → 0xBF | 15381849 | 0x20 → 0x23 |
| 15381952 | 0x1F → 0x3F | 15381953 | 0x20 → 0x23 |
| 15381984 | 0x1F → 0xBF | 15381985 | 0x20 → 0x23 |
| 15382092 | 0x1F → 0x3F | 15382093 | 0x20 → 0x23 |
| 15382240 | 0x1F → 0xBF | 15382241 | 0x20 → 0x23 |
| 15382284 | 0x1F → 0x3F | 15382285 | 0x20 → 0x23 |
| 15382568 | 0x1F → 0xBF | 15382569 | 0x20 → 0x23 |
| 15382620 | 0x1F → 0x3F | 15382621 | 0x20 → 0x23 |
| 15382700 | 0x1F → 0xBF | 15382701 | 0x20 → 0x23 |

#### 5.5.7 `dynamic_legacy_init.json`（历史 LKM 补丁白名单）

只有 1 条记录（如新增版本需同步更新，数量不做硬性校验，但匹配必须唯一）：

```json
[{"source":"ColorOS16 第六版 by@百年hons · KernelSU 3.2.5 LKM",
  "image_sha256":"d3cb6a5e3c35958570ec0a162ec3ef37382f7438980af90c60d2da4381390269",
  "init_sha256":"e015304bde4725e64c0c5f74ab97a957cef58436fb5b7b64fc032216898fc1ff",
  "original_init_sha256":"76ed01a22c2710bbeb7c7476845928b7e91e0137ff2307994e886d469dd854fd",
  "module_sha256":"5933eca4ec82dacff4209745dd7228cf95352aef7423ba7434f8542bc848aa8c"}]
```

匹配条件（2.4/5.2.3）：`image_sha256 == SHA256(整个 init_boot)` 且
`init_sha256 == SHA256(当前 init 条目)` 且 `original_init_sha256 == SHA256(init.real 条目)` 且
`module_sha256 == SHA256(kernelsu.ko 条目)`；**四条全等**才允许把旧补丁回滚成原版。

---

## 6. 设备识别与安全前置

> 原则：**能读的都不猜；读不到就停**。所有"名称匹配"都用产品属性，不用管理器/内核名称推断版本。

### 6.1 ADB 事实采集（`BT.a`）与识别门槛

见 1.9。进入动态 Root 前必须满足的硬门槛：

| 门槛 | 判据 | 失败文案 |
|---|---|---|
| 唯一 ADB 设备 | `adb devices -l` 恰 1 台且 `device` | `"未检测到 ADB 设备，请在系统内开启 USB 调试。9008 模式请手动选择。"` / `"检测到多台 ADB 设备，请只连接待识别的平板。"` / `"ADB 尚未授权，请在平板允许这台电脑。"` |
| 已进系统 | `sys.boot_completed == "1"` 且 `ro.bootmode` 不含 `recovery|sideload` | `"Android 系统尚未完成启动，请进入系统后重新识别。"` |
| 识别期稳定 | 收尾再查 `sys.boot_completed` 仍为 1 | `"系统启动状态在识别期间改变，请重新识别。"` |
| 未占用 9008 | EDL 前 `probe().Count == 0` | 四代 `"请先进入 Android 并授权 ADB 后执行自动 Root"`；五代/无极见 3.3/4.3 第 2 步 |

`plan.A(command)`（EDL 前复检）与 `Ba.A(command, serial)`（刷后复检）都重新走 `BT.a + BE.A` 并比较
`serial/fingerprint/kernel/slot`（以及 `RequiresHyperOs4Proof`、`StockSigning.Firmware`）。

### 6.2 机型判定

`Bd` 机型表（`BE.models`）：

| Id | 名称 | 属性前缀 | 动态 Root 可用 |
|---|---|---|---|
| `y700_1` | Y700 一代 | `TB9707` | 否 |
| `y700_2` | Y700 二代 | `TB320` | 否 |
| `y700_3` | Y700 三代 | `TB321` | 否 |
| `y700_4` | Y700 四代 · TB322 | `TB322` | 是（现场动态 Root） |
| `y700_5` | Y700 五代 · TB323FU | `TB323` | 是 |
| `y700_5g` | Y700 无极 · TB324ZC | `TB324` | 是 |

属性前缀匹配正则：`(?<![A-Z0-9])<PREFIX>(?:[A-Z]{1,3})?(?![A-Z0-9])`（忽略大小写）。
匹配顺序（`BE.A(facts)`）：先看 `ro.boot.product.hardware.sku`、`ro.boot.hardware.sku`、
`ro.product.vendor.model`、`ro.product.odm.model`，唯一命中即采用；否则退回 `Identity.Reported`。

`BE.A(facts, modelId)`（动态 Root 入口）：

1. `detected = BE.A(facts)`、`selected = modelId == null ? detected : BE.A(modelId)`；
   `selected == null` → 抛 `"未识别受支持的 Y700 机型，请重新选择；自动免解仅提供 Y700 机型。"`
2. `detected != null && detected.Id != selected.Id` → 抛
   `"选择的 <selected.Name> 与检测到的 <detected.Name> 不一致，请重新选择。未请求进入9008。"`
3. `!selected.Available` → 抛 `"<name>：<ResourceStatus> 未请求进入9008。"`
4. 按机型走专属校验：`y700_5g` → `Bm.A(facts)`；`y700_5` → `BL.A(facts)`；
   `y700_4` → 要求 `Identity.Supported`，**或** 满足"移植系统兜底"：
   `!OtherLenovoModel && HyperOsHint && BootCompleted=="1"` 且 `ro.bootmode` 不含 `recovery|sideload`
   （`BE.A(aL, "y700_4")`）。否则抛
   `"尚未核验 TB322FC 身份，不能仅凭手动选择使用四代资源。"`

各代专属身份校验（`BL.A(facts)` / `Bm.A(facts)`）：

- 五代：`Identity.Reported == "TB323FU"`（忽略大小写）；所有型号类属性里出现的 `TB\d{3}[A-Z]{1,3}`
  必须**全部**是 TB323FU；内核 `\A6\.12\.[0-9]+-android16-[0-9]+(?:[-+].*)?\z`；
  `coldtool.kernel.page_size == "4096"`；`ro.product.cpu.abi`（若有）必须 `arm64-v8a`。
  文案：`"实际机型未确认为 Y700 五代 TB323FU，不能使用五代 efisp 和引导。"` /
  `"五代当前只内置 android16-6.12 的 KSU / SukiSU LKM；实际内核不匹配，未请求重启或刷写。"` /
  `"五代当前配套 LKM 为 4 KiB 页大小；未确认实际页大小或为 16 KiB，未请求重启或刷写。"` /
  `"五代处理器架构不符合 AArch64 LKM。"`
- 无极：同上但型号 `TB324ZC`；文案前缀改为 `"无极…"`。

### 6.3 GPT 布局校验

#### 6.3.1 四代：15 个锚点必须与 `.358` 布局完全一致（`aL.A(live, BA.A().layout)`）

锚点：`metadata, userdata, misc, boot_a, boot_b, abl_a, abl_b, init_boot_a, init_boot_b,
vendor_boot_a, vendor_boot_b, vbmeta_a, vbmeta_b, recovery_a, recovery_b`。

每个锚点：设备侧恰 1 个、`.358` 布局侧恰 1 个，且 `Lun/Start/Count` 全等（`userdata` 允许 Count 不同：
远端实际容量不同）。任一不符 → 抛
`"机型分区核验失败：<name> 与 TB322FC 布局不匹配，未授权刷写。"`

`BA.A()` 自身会校验 `root_system358.json` 元数据完整性（`id=="official_1.5.10.358"`、
`profile_ids` 5 个唯一、`compatible` 8 项且与固定分区名集合一致、每项 `allowed` 非空），
否则抛 `".358 A 槽启动链元数据不完整。"`

#### 6.3.2 五代 / 无极：必需分区集合 + 范围 + 容量

见 3.3 第 7 步 / 4.3 第 7 步（`BL.A(list)` / `Bm.A(list)`）。

#### 6.3.3 A/B「同系统」校验（写入前的最后一道保险）

| 代 | 触发条件 | 读哪些分区 | 判据 | 失败文案 |
|---|---|---|---|---|
| 四代 | `plan.Slots.a(currentSlot)`（目标槽 ≠ 当前槽，含 "ab"） | `vbmeta_system_a` / `vbmeta_system_b` | 两文件 SHA256 相等 | `"A/B 底层系统不同，所选槽位不属于当前系统；未写入 Root。"` |
| 五代 | `other == true` | `boot_a`/`boot_b` 与 `vbmeta_system_a`/`vbmeta_system_b` | 两组各自 SHA256 相等 | `"五代 A/B 启动链或系统不同，所选槽位与当前系统不匹配；未写入 Root。"` |
| 无极 | `other == true` | 同上 | 同上 | `"无极 A/B 启动链或系统不同，所选槽位与当前系统不匹配；未写入 Root。"` |

四代还要求：`BP.A` 判定的 `Current` 必须等于 `facts` 读到的 `ro.boot.slot_suffix`，
否则 `"Android 槽位与实际 GPT 路由不一致，停止提取后的修补"`；五代/无极为
`"五代 ADB 与 GPT 槽位不一致，未写入。"` / `"无极 ADB 与 GPT 槽位不一致，未写入。"`

### 6.4 内核 / KMI 校验

| 代 | 判据 | 失败文案 |
|---|---|---|
| 四代（动态） | `uname -r == "6.6.118-android15-8-g350f378eb496-ab14943902-4k"` | `"当前内核的现场修补兼容性未验证，请使用手动方式；GKI 不能通过原分区现场生成。"` |
| 五代 | 正则 `\A6\.12\.[0-9]+-android16-[0-9]+(?:[-+].*)?\z` + `page_size==4096` + `abi==arm64-v8a` | 见 6.2 |
| 无极 | 同五代 | 见 6.2 |
| 四代 boot 内核 | 修补前若内核 SHA256 ≠ `STOCK_KERNEL`，必须含 `"KP1158"` 标记才允许尝试 kptools 还原 | `"实际内核二进制与内置驱动未验证匹配，停止修补；没有按版本名称猜测。"` |
| APatch 补丁结果 | `KP1158` 偏移有效；`+8..+12 == {0,3,13,0}`；`+232..+328` 全 0 | `"APatch 官方补丁认证字段不符"` |
| 五代/无极 init_boot 的 init | `init` / `init.real` 必须是 AArch64 ELF（`e_machine(18)==183`） | `"<前缀>原始 init 不是可核验的 AArch64 ELF，停止修补。"` |

其它分路的刷后内核校验（装管理器时，仅当 `system_id` 属于对应系统时执行）：

- `BN.a(system_id)`（HyperOS4 v1）：`BN.A(command, serial, profile)` →
  `adb shell uname -r` 必须 ∈ `{"6.6.118-android15-8-g350f378eb496-ab14943902-4k",
  "6.6.102-android15-8zakozako"}`；`mode=="GKI"` 时必须后者；`mode ∉ {GKI, preflight}` 时必须前者。
  文案：`"当前内核不是 HyperOS4 v1 已核验的原内核 / GKI 标识，已停止。"` /
  `"当前未运行配套杂鱼 GKI 内核；请先点击进入9008并更新，再安装 40811 管理器。"` /
  `"当前内核不匹配所选原内核方案；请先点击进入9008并更新。"`
- `BA.A(system_id)`（`.358`）：要求 `ro.build.fingerprint` 匹配
  `(?:^|[/_])ZUXOS[_-]1\.5\.10\.358(?:[_/:]|$)`，内核同上两条之二，`mode` 规则同上（文案以 `.358` 开头）。
- `aZ.A(system_id)`（`official_1.5.10.259`）、`ay.A`（`official_1.5.10.259` 特殊）：固定 A 槽分路，
  只写 `init_boot_a` / `vbmeta_a`（需要时 `abl_a`）。

### 6.5 槽位读取与目标槽决策

1. **Android 侧**：`adb shell getprop ro.boot.slot_suffix`，只接受 `_a`/`_b`；否则
   `"当前 A/B 槽位未识别，未请求进入9008。"` / `"无法识别 Android A/B 槽位，已停止 Root 更新。"`
2. **GPT 侧**：`BP.A` 用 `boot_a/boot_b` 属性位 `0x0004000000000000` 判活动槽（6.3.3/2.5.1）。
3. **目标槽**（`Bp`）：

   | `Slots.Id` | `Targets` | `TargetSlot = Slots.A(current)` | `other = Slots.a(current)` |
   |---|---|---|---|
   | `"a"` | `["a"]` | `"a"` | current=="b" |
   | `"b"` | `["b"]` | `"b"` | current=="a" |
   | `"ab"` | `["a","b"]` | **`current`（保持当前启动槽）** | true |

   `WrittenSlots`（给 UI 的展示串）：`"A 槽"` / `"B 槽"` / `"双槽 A + B"`。
4. 切槽只在 `Current != Target` 时发生（2.5.2）；`Current == Target` 时只做 GPT 复核 +
   `--setactivepartition=<1|2>`。
5. `--setactivepartition` 数值：目标槽 `a` → `1`，`b` → `2`。

### 6.6 恢复原版路线（**动态 Root 本身没有回滚写回**）

> 明确结论：`BJ`/`Bj` 流程**只写新生成的镜像**，失败或成功后都**不会**把原始分区镜像写回；
> 唯一的回滚材料是 Stage 里 `compat_*.img`（四代现场提取）——而它在"全部成功+已装管理器"后会被
> 1.10 的自动清理删除。所以"恢复原版"必须走下面三条独立路线之一。

1. **prebuilt 恢复 profile（推荐，四代专用）**：
   - 入口 `Bc.A(facts, modelId)`（`B\BC.cs` 的 `Bc`），要求：
     1. `BE.A(facts, modelId).Id == "y700_4"`，否则抛
        `"当前机型尚无已核验的原版恢复资源，不能使用四代镜像。请提供对应版本的完整原包。"`
     2. serial / fingerprint 非空、`Identity != null`、`BootCompleted == "1"`；
     3. `Bu.A(facts, aw.A())` 匹配到当前系统：`CanApply == true`、`SystemId` 以 `"official_"` 开头、
        `CurrentSlot ∈ {A,B}`；否则抛
        `"未确认当前系统的配套原版恢复方案。<Summary> 不会按管理器或内核名称猜测原包。"`
     4. 在 profiles 中筛选 `system_id == match.SystemId && restore_original && !placeholder &&
        !HasManager && files != null && files.Length > 0`，必须**恰好 1 个**，否则抛
        `"当前系统缺少唯一的原版恢复资源，尚未进入9008。"`
     5. `aw.A(profile)` 校验 `files[]` 每项存在、长度、SHA256 全对，否则
        `"Root 配套文件缺失或损坏：<name>。请重新下载或导入配套资源。"`
   - 执行器 `aX.A(profile, preferRoot, drive, stage, isRestore:true)`：只处理 **A 槽**（必要时先切槽），
     写入 profile 自带的 `boot/init_boot/vbmeta/abl` 中已定义的分区，逐条完整回读 + SHA 校验，
     然后 misc 清标记 + `--reset` 进系统；`HasManager` 的恢复 profile 不安装管理器
     （筛选条件 `!HasManager` 已排除）。资源来自 `root_profiles.json` + `root_objects.json` 的
     下载对象缓存（云端/预下载目录）。
2. **整包刷机**：四代用 `rom_manifest.json` + 固定 `rawprogram*/patch*.xml` 全量刷写（`A.C` 里 `c` 的
   整包流程，不在本文范围）；五代/无极没有 prebuilt 回滚，必须整包官方固件。
3. **手工回滚（仅限失败/成功但**尚未**清理前）**：
   四代 Stage 中 `compat_boot_a.img` / `compat_init_boot_a.img` / `compat_vbmeta_a.img` /
   `compat_abl_a.img`（含 `_b`）就是写入前的原始分区镜像；用同格式 XML + `--sendxml=...` 写回即可。
   注意 `compat_*` 是**整分区**长度，可直接作为 `num_partition_sectors=Count` 的 program 行写回。

---

## 7. 与 UI 的交互契约

### 7.1 输入

| 输入 | 类型/取值 | 来源 | 用途 |
|---|---|---|---|
| `command` | `A.C`（`Cd`） | UI | 所有子进程执行 + 日志/进度 |
| `probe` | `Func<List<aE>>` | `ae.A` | 9008 枚举 |
| `wait` | `Action` | `Thread.Sleep(2000)` | 等待 9008 端口 |
| `androidWait` | `Action` | UI | 进"等待系统启动"前的一次性提示 |
| `confirm` | `Func<string,bool>` | UI MessageBox | 进 9008、卸载重装、恢复/换 Root 确认 |
| `facts` | `BT` | `BT.a` | 计划输入（serial/fingerprint/kernel/Identity/props/managers） |
| `managerPackage` | `me.weishu.kernelsu` / `com.sukisu.ultra` / `me.bmax.apatch` | 管理器下拉（`BB.Package`） | → `BG.a` 生成 profile |
| `modelId` | `Bd.Id` 或 `null`（自动） | 机型下拉 | 机型判定 |
| `slotsId` | `"a"` / `"b"` / `"ab"` | 槽位下拉（`Bp`） | 目标槽 |
| `preferRoot` | bool | "用 root 权限重启"勾选 | `su -c 'reboot edl'` vs `adb reboot edl` |
| `basePath` | 字符串（`Base`） | UI | 推断 NTFS/3GiB 工作盘 |
| `stageOverride` | `string?` | 动态 Root 传 `null` | 指定 Stage 目录 |
| 预下载资源目录 | `path.Text`（整包目录/解压目录） | UI 浏览框 | **仅**整包刷机/prebuilt 路线使用；动态 Root 不用 |

动态 Root 的 UI 调用点（`A\D.cs`）：`bj.A(plan, preferRoot, global::A.b.Base)`，
`finally` 中 `sessionPath = bj.Stage`。

### 7.2 输出字段

`Bj` 公开字段（顺序即语义推进）：

| 字段 | 类型 | 置真时机 | 意义 |
|---|---|---|---|
| `Stage` | string | 进入 9008 前 | 本次会话目录（无论成败都有值） |
| `TargetSlot` | `"a"`/`"b"` | 读完 GPT | 实际写入/启动的目标槽 |
| `WrittenSlots` | string | 同上 | `"A 槽"` / `"B 槽"` / `"双槽 A + B"` |
| `WritesStarted` | bool | 第一次写命令前（含切槽） | 已开始改动设备 |
| `ImagesWritten` | bool | 最后一个写入命令返回 | 镜像已写入（未验证） |
| `ImagesVerified` | bool | 全部回读 SHA 通过 | 镜像已写入且完整回读一致 |
| `SystemRequested` | bool | misc 写完并 `--reset` 后 | 已请求启动 |
| `AndroidBootConfirmed` | bool | ADB 确认同一台机器启动完成 | 系统已起来 |
| `ManagerInstalled` | bool | APK 安装 + versionCode 校验通过 | 管理器就绪 |
| `InstalledManagerSerial` | string | 同上 | 安装目标的 ADB 序列号 |

报告对象 `bl`（UI 的"操作结果"）由 `bl.A(kind, title, firmware, profile)` 创建，固定 6 个步骤：
`package(包校验) / write(镜像写入) / readback(刷后回读) / boot(启动状态) / manager(管理器) / root(Root 状态)`，
状态枚举 `bk = {Pending, Running, Passed, Skipped, Requested, NotApplicable, NeedsConfirmation,
Failed, NotReached, Unknown}`。动态 Root 的填写规则（`bN.A`）：

| 步骤 | 状态判定 | detail 文案 |
|---|---|---|
| `package` | 调用方在 `BG.A()` 后直接置 `Passed` | `"内置配套资源长度和 SHA256 已核对。"` |
| `write` | `ImagesWritten ? Passed : (!WritesStarted ? NotReached : (failed ? Failed : Unknown))` | 由 `bN.A` 给默认文案；四代 UI 若 `ImagesWritten` 会**覆写**为 `Passed` + `"现场生成的镜像已写入 <WrittenSlots>；不使用预制 Root 包。"` |
| `readback` | `ImagesVerified ? Passed : ((ImagesWritten && failed) ? Failed : NotReached)` | `"本次写入分区完整回读与 SHA256 一致。"` / `"未完成本次 Root 分区完整回读核对。"` |
| `boot` | `AndroidBootConfirmed ? Passed : (SystemRequested ? Requested : ((ImagesVerified && failed) ? Failed : NotReached))` | `"已确认同一台平板 Android 启动完成且 ADB 已授权。"` / `"已请求进入 Android；尚未取得开机和 ADB 授权的确认结果。"` / `"尚未完成进入 Android 的启动请求。"` |
| `manager` | `HasManager ? (ManagerInstalled ? Passed : ((ImagesWritten || SystemRequested) && failed ? Failed : NotReached)) : NotApplicable` | `"配套 APK 已安装，包名和版本代码已核对。"` / `"此恢复方案不安装管理器，已有 APK 保留。"` |
| `root` | `HasManager ? NeedsConfirmation : NotApplicable` | `"尚未取得 Root 权限证明；管理器已安装不代表 Root 已生效。"` |

另外：`device_serial` 在安装器确认后写入；`kernel`、`firmware`、`profile_id/label`、`started_utc`、
`finished_utc`、`completed`、`failed`、`cancelled`、`error`、`next_action`、`work_directory`、`log_file`
由报告器维护。`kind`：动态 Root 为 `"root_update"`，prebuilt/恢复为 `"root_update"`/`"restore"`。

### 7.3 阶段文案（`status`，UI 直接展示，C++ 要逐字对齐）

| 时机 | 文案 |
|---|---|
| 进 9008 前（四代） | `"自动进入9008，准备提取实际启动分区…"` |
| 进 9008 前（五代） | `"五代进入9008，准备高版本引导…"` |
| 进 9008 前（无极） | `"无极进入9008，准备专用引导…"` |
| 等待 ADB/身份 | `"检查 ADB 连接和设备身份…"` |
| 已发重启 | `"已请求进入 9008，等待 USB / COM 端口…"` |
| 9008 就绪 | `"9008 已就绪 · <port>"`；未装驱动时 `"9008 USB 已连接 · 等待 COM 串口就绪（i / 30）…"` |
| 五代引导 | `"发送五代多镜像引导：<version>；尚未开始写入。"` → `"五代 Firehose 会话已确认；继续读取 GPT。"` |
| 无极引导 | `"无极专用引导会话已确认，开始只读核验。"` |
| 四代 A/B 核对 | `"读取 A/B 系统签名，核对所选槽位…"` |
| 四代提取 | `"现场提取 <A|B> 槽启动镜像，核对 AVB…"` |
| 四代修补 | `"现场修补 <A|B> 槽，并核对签名…"` |
| 四代写入 | `"刷入现场生成的 <profile.label> · <A|B> 槽…"` |
| 五代预检 | `"读取五代所选槽位，准备现场修补…"` |
| 五代写入 | `"写入五代 <A|B> 槽 init_boot，完整回读核对…"` |
| 无极预检 | `"读取无极所选槽位，准备现场修补…"` |
| 无极写入 | `"写入无极 <A|B> 槽 init_boot，完整回读核对…"` |
| misc 完成 | `"Android 启动标记完整回读一致；保留 misc 其他字段和 A/B 元数据，未设置清除数据参数。"` |
| 重启后 | `"已清除 Recovery 启动请求并请求进入 Android，等待系统与 ADB 授权后安装所选管理器。"` |
| 等系统 | `"等待系统启动和 USB 调试授权…"` |
| 装管理器 | `"正在安装 <label> 管理器…"` |

### 7.4 产物 JSON schema（Stage 内，UTF-8）

| 文件 | 字段 |
|---|---|
| `dynamic-build.json` / `dynamic-build-<slot>.json` | `manager, source{分区:sha256}, generated{分区:sha256}, signature_verified(bool), stock_kernel_sha256, prebuilt_firmware_used(bool), stock_version, legacy_stock_signing(bool), abl_written(bool)` |
| `dynamic-slots.json` | `{"selected_slots":["a",...],"boot_slot":"<a|b>","generated":{"<分区名>":"<sha256>"}}` |
| `gen5-layout.json` | `schema(1), sector_size(4096), loader_version, partitions[{name,lun,start,sectors,attributes}]` |
| `wuji-layout.json` | `schema(1), sector_size(4096), partitions[{name,lun,start,sectors,attributes}]` |
| `gen5-build.json` / `wuji-build.json` | `model("TB323FU"/"TB324ZC"), manager(package_name), target_slots[], boot_slot, init_boot_sources{slot:sha256}, generated{文件路径:sha256}, raw_init_boot(true), vbmeta_parsed(false), hardware_tested(false)` |
| `edl_handshake.json` | `schema(1), port, initial_hello_missing(true), firehose_reported_sahara(true), sahara_resync_attempts(1), state("started"/"firehose_confirmed"/"firehose_not_confirmed"), partition_writes(0), device_reset(false)` |
| `gen5_<tag>_program_check.json` | `schema(1), loader, partition, lun, start, sectors, image_sha256, exact_known_diagnostic(true), exit_code(0), fresh_trace(true), ordered_ack_success(true), readback_required(true), image_verified(true)` |
| `session_cleanup.json` | `status("cleaned"/"partial"/"retained"), finished_utc(ISO8601), deleted_logical_bytes, deleted[{name,length}], warnings[]` |
| `.y700-session.json` | `schema(1), version("2.9.21"), directory` |
| `session_info.txt`（prebuilt 路线） | `"ROOT=<label>\r\nROM=…\r\n按设置不备份现有分区；保留启动链核验和刷后回读。"` |

> 这些 JSON 不参与安全判定（除 `gen5_<tag>_program_check.json` 的写入完成判定本身），
> 只作为审计/排障材料；不要用它们替代设备侧校验。

---

## 8. 依赖边界：四代动态 Root 的「云端资源」与「纯本地生成」

先给结论：**`Bj.A`（四代动态 Root）运行期完全不联网**。它不发 HTTP、不读下载目录、
不读 `root_objects.json`。所有材料要么由反编译包里内嵌/随包（`bin\dynamic-root`、内嵌 JSON），
要么在运行时从设备 EDL 读回。所谓"依赖云端"只体现在**它处理的系统/ABL 本身来自哪里**，
以及**没有被动态 Root 覆盖的其它路线**（prebuilt root / restore / 整包刷机）。

### 8.1 可纯本地生成（字节级可复现，不依赖任何云端内容）

| 产物 | 依赖 | 说明 |
|---|---|---|
| 修补后的 boot（stock kernel 或 APatch 内核） | 设备读回的 boot + `kptools.exe`/`kpimg` + `dynamic_restore.json` | kptools 是随包第三方工具；还原记录是随包常量 |
| 修补后的 boot/init_boot 的 AVB | `aosp-test-avb.xml`（随包密钥）+ AVB 结构算法 | 重签只用该密钥，不需要 OEM 私钥 |
| 修补后的 init_boot（LKM） | 设备读回的 init_boot + `ksuinit`/`sukiinit`/`ksu.ko`/`suki.ko` | CPIO/gzip/LZ4 全本地实现 |
| 新 vbmeta（四代） | 设备读回的 vbmeta + 5.3.5 算法 | 只能改 hash 描述符与 `boot` 链公钥 |
| test-abl.bin 写入镜像 | 随包 `test-abl.bin` | 但**是否允许写**依赖 ABL 兼容性判定（见 8.2） |
| GPT 槽位切换/新 GPT | 设备读回的 6 个 GPT | 纯计算 |
| XML、布局 JSON、日志、报告 | 无 | 纯本地 |
| 五代/无极的 `efisp` 镜像 | 随包 `efisp.efi`（+ 零填充到分区大小） | 纯本地 |
| 五代/无极的 init_boot（去 footer） | 设备读回 + 随包 ko/init | 纯本地 |
| 无极的 `abl` 写入镜像 | 随包 `wuji-root\abl.img`（固定 1 MiB，SHA 固定） | **原样拷贝**，非生成 |

### 8.2 依赖「Y700Remote 云端 / 外部准备」的部分

| 内容 | 来源 | 在动态 Root 中的作用 | 若缺失/不匹配 |
|---|---|---|---|
| **被 Root 的系统本身**（四代 OS4 分支） | HyperOS 4.0 v1 移植包（`root_profiles.json` 里 `hyperos4v1` 条目 / `hyperos4_source` 目录，官方下载目录里的移植包） | 设备上已是该系统；动态 Root 只读+改 boot/init_boot/vbmeta | ABL 哈希 ≠ `64fb…` → 抛 `"移植系统实际 ABL 不属于已核验 OS4；未授权刷写。"`；六分区白名单不匹配 → `"OS4 实际启动链不匹配：<name>，未授权刷写。"` |
| **OS4 的 ABL**（`root_profiles/hyperos4v1/source/abl.img`） | 移植包 | OS4 分支**保留设备原 ABL**（不写 test-abl） | 无法由本地生成；OS4 白名单只认这一个哈希 |
| **OS4 的 vbmeta 必须 test-key 签名** | 移植包作者用 AOSP test key 构建 | OS4 分支要求 `Bo.A(vbmeta, TEST)` 通过 | 用 OEM key 构建的移植包 → 抛 `"OS4 ABL 与现有 AVB 公钥不匹配，停止修补。"` |
| **`test-abl.bin` 是否允许写** | 判定依赖：`dynamic_trust.abl_sha256`（随包常量）/ `BK.A`/`Bk.A`（随包常量）/ `BC.A` 平台证书比对（设备 ABL vs 随包 test-abl） | 新版官方系统分支写 `test-abl.bin` | 设备 ABL 既不在白名单、也不与 test-abl 同平台、又不是 legacy → `"当前 ABL 的签名/回滚兼容性未验证，不能自动套用免解 BL 路线。"` |
| **管理器 APK 与内核材料** | 随安装包内嵌（`bin\dynamic-root\*.apk/ko`；五代/无极 `bin\*-root\*.ko`） | 安装管理器、注入模块 | 清单校验失败 → `"内置动态 Root 工具缺失或损坏：<name>"` |
| **`rom_manifest.json` / 内嵌程序文件**（prebuilt 整包路线） | 随包 | 动态 Root 只做 `A.b.a(manifest)` 完整性自检 | 失败 → `"程序配套文件损坏或被替换：<name>"` |
| **prebuilt Root / 恢复原版镜像**（`root_profiles` + `root_objects` 下载对象） | 云端对象仓库（`files/<sha256>.zip`）或用户预下载目录 | **动态 Root 不使用**；仅在 prebuilt/restore 路线使用 | 缺失 → `"Root 配套文件缺失或损坏：<name>"` |
| **整包官方固件 / ColorOS 移植包 7z** | `download_catalog.json` 的 URL + NDM 下载 | **动态 Root 不使用**；整包刷机/换系统用 | 与本文无关 |

### 8.3 一句话结论（给移植排期用）

- 要把**四代动态 Root** 做成纯本地能力：只需随包携带 `bin\dynamic-root`（13 个文件）+ 3 个内嵌 JSON
  （`dynamic_trust` / `dynamic_restore` / `dynamic_legacy_init`）+ `root_hyperos4.json` / `root_system358.json`
  （若要做 OS4 分支和布局锚点校验）。**运行期零网络**。
- 但"能不能成功 Root"取决于**设备侧输入**：OS4 移植包的 ABL/vbmeta 是否已用 test key 构建；
  官方原系统的 ABL 是否在信任白名单内或与 `test-abl.bin` 同平台。这两点无法本地伪造。
- 五代/无极：动态 Root 所需内容 100% 随包（`bin\gen5-root` / `bin\wuji-root`）+ 设备读回，
  没有云端参与；`abl.img`/`efisp.efi` 是固定哈希的随包二进制。

---

## 9. 移植落地：硬规则、坑与验收清单

### 9.1 必须先实现的 12 条硬规则（与顺序强相关）

1. **任何写入前**必须完成：资源清单 SHA 校验 → 设备身份复检 → 9008 端口守卫 → GPT 解析/锚点校验
   → 活动槽判定 → A/B 同系统校验 → AVB 全链校验 → 待写文件 SHA 记录。
2. `WritesStarted` 必须在**第一个会改设备的命令之前**置位（四代包含切槽；五代/无极包含 efisp 写）。
3. 每条写命令之后**必须**完整回读并比对 SHA，不能只信 `{All Finished Successfully}`。
4. 回读比对是**长度 + SHA256** 双条件（长度先查，防短读）。
5. 四代切槽顺序：准备（只读）→ 执行（写主/备 GPT + `--setactivepartition`）→ **然后**才是 root 镜像写入。
6. 五代/无极切槽顺序：准备 → GPT 复核 →（五代先写 efisp / 无极先写 ABL+efisp）→ 执行切槽 →
   再写 init_boot（两代顺序不同，见 3.3/4.3）。
7. 所有 EDL 命令都带完整参数前缀（`--port/--memoryname/--zlpawarehost/--noprompt/
   --showpercentagecomplete/--search_path`），只有探测命令追加 `--noreset --skipstorageinit`。
8. 读命令必须带 `--convertprogram2read`，写命令**绝不**带。
9. AVB：hash 覆盖 `original_image_size`（不含 footer）；footer 的 12/20/28 三字段必须同步更新；
   重建镜像的长度保持不变（分区大小）。
10. AVB 重签只在 `algorithm_type == 2`（RSA4096-SHA256）时可行；其它情况要么拒绝，要么保持无签名。
11. 五代/无极的 init_boot 产物**故意不带 AVB footer**（尾部清零）；不要"顺手"补签名。
12. 管理器安装必须校验 `versionCode`，并在安装前用 `ro.boot.slot_suffix` 复核启动槽 = 目标槽。

### 9.2 坑清单（每条都是实际会踩的）

1. **四代要求 vbmeta 可重签**：`Bo.A(newVbmeta, TEST)` 是硬门槛。设备若是"无签名 vbmeta（alg=0）"
   或不是 RSA4096（alg=1/2 之外），四代动态 Root 必然失败；不要试图用 `kptools` 绕过。
2. **OEM 公钥会被替换**：重签不是"用原密钥签"，而是**把公钥替换为 aosp-test 公钥并重签**。
   因此只有 bootloader 允许 test key（OS4 ABL / 白名单 ABL / legacy ABL）时才可行。
3. **chain 公钥只替换 `boot`**：`recovery`/`vbmeta_system` 的链公钥不动，必须保持原签名有效；
   动它们会立刻在 `bg3.A(merged)` 阶段失败。
4. **`boot` 与 `init_boot` 的 footer 语义不同**：boot 重建要**保留** AVB（重签）；
   五代/无极 init_boot 重建要**丢弃** footer（尾部全 0）。
5. **`Array.Clear(1580,4)`**：五代/无极产物要清零 boot header v4 的 `signature_size`；漏掉会导致
   设备校验签名长度不匹配。
6. **LZ4 是 legacy frame，不是标准 LZ4 frame**：magic `0x184C2102`，无 frame descriptor/checksum，
   每块 4 字节长度前缀；压缩侧只写全 literal 块。
7. **gzip 检测在镜像偏移 4096**（ramdisk 起点），不是文件 0。
8. **CPIO ino 必须递增**：新条目 ino = 现有最大 ino + 1（`init`）与 +2（`kernelsu.ko`），
   顺序插入在 `TRAILER!!!` 之前；其它条目必须原样保留（含 13 个字段）。
9. **CPIO `namesize` 含 NUL**；写 `namesize = name 字节数 + 1`，且数据区 4 字节对齐、归档末尾 512 对齐。
10. **`mode` 常量**：`init` = 33256（0o100750），`kernelsu.ko` = 33188（0o100644）。
11. **kptools 还原不精确**：`-u` 之后必须校验 SHA；不等就套 `dynamic_restore.json` 的 44 条
    字节补丁（0x1F→0x3F/0xBF，0x20→0x23），再校验 —— 这是"官方 KernelPatch 反补丁"的已知残留。
12. **APatch 认证字段**：`KP1158` 后 `+8..+12 == {0,3,13,0}`、`+232..+328` 全 0，
    否则拒绝写入（防止 kptools 版本不匹配）。
13. **GPT 属性是 byte 级写入**：活动槽 = 分区项 `+54` 的 bit2；boot 槽特殊值 active=63、inactive=(x&~7)|2；
    LUN 1/2（`xbl` 槽）**不参与**切槽时的类型 GUID 交换。
14. **备份 GPT 位置**：`Start = lastLba - 4, Count = 5`（4 扇区分区项 + 1 扇区头）；
    主 GPT 是 `Start = 1, Count = 5`（1 扇区头 + 4 扇区分区项）。写备份在前、主在后。
15. **`--setactivepartition` 的值是 `1`/`2`**，不是 `a`/`b`。
16. **misc 写法固定 1 扇区**：清 `[0,32)` 与 `[64,832)`，Android 启动不需要写任何标记；
    写完必须回读比对再 `--reset`。
17. **9008 端口守卫必须在每次命令前做**，且 `aT` 还要比 `InstanceId + Location`——
    只比 COM 号会在"拔插后重新枚举到同一个 COM"时误判。
18. **五代 2.0.11.043 的两条假 ERROR** 必须按 3.5 的组合条件精确放行，且只对"单条写入"生效；
    多条目 XML、旧 `port_trace.txt`、非 0 退出码都必须失败。
19. **五代降档只在两套都失败时才报最终错误**，且错误里要带两套各自的失败摘要。
20. **自动清理会删 `compat_*.img`**（原始分区镜像）——需要回滚材料就必须在会话成功结束前另存。
21. **Stage 必须 NTFS + 3 GiB 空闲**；四代每个槽要读约 8 个分区（boot 100 MiB、vendor_boot 100 MiB、
    recovery 100 MiB、dtbo 32 MiB 等 ≈ 340 MiB/槽），加上生成镜像与回读副本，峰值约 1–2 GiB。
22. **UI 回调线程**：`log/status/progress/confirm/androidWait` 都在工作线程调用，C++ 实现必须
    `QMetaObject::invokeMethod(..., Qt::QueuedConnection)` 或信号槽切回主线程；`confirm` 是模态弹窗。
23. **`preferRoot` 的 su 探测**：`command -v su` 命中后还要 `su -c 'id'` 含 `uid=0`，否则不许发
    `su -c 'reboot edl'`（会卡在授权弹窗上，导致"等待 9008 超时"这种误报）。
24. **`adb reboot edl` 允许失败**：命令返回非 0 不代表没进 9008，必须继续 `ar` 轮询。
25. **中文文案不要改**：这些字符串同时是用户可见提示与日志/诊断对齐依据（尤其 2.7、3.5、6 章的
    错误文案），C++ 移植建议原样保留。

### 9.3 C++ 落地模块建议（与 C# 类一一对应，便于对照审查）

```
core/root/
  RootTypes.h            // A.B 区域、Bp 槽位、BT facts、aW profile、Bd 机型、bl/bk 报告
  AvbImage.h/.cpp        // Bg + Bo：footer/vbmeta 解析、验签、重签、公钥 blob
  BootImage.h/.cpp       // BH：boot/init_boot 头、CPIO、gzip、LZ4、AVB footer 重建
  DynamicPlanBuilder.h/.cpp  // BJ：四代计划构建（内核/init_boot/vbmeta/ABL 分支）
  DynamicRootRunner.h/.cpp   // Bj：三代执行器 + Stage/状态位
  GptLayout.h/.cpp       // A.b + BP：GPT 解析/CRC/槽位属性/切槽
  SlotSwitch.h/.cpp      // BP 的 prepare/execute
  Edl/
    FhLoader.h/.cpp      // 命令模板 + at/BM 输出校验
    SaharaServer.h/.cpp  // 四代 loader.melf / 五代双版本 / 无极专用引导
    EdlSession.h/.cpp    // 端口守卫、aT 握手、ar 等待、av misc/重启
  ModelDetect.h/.cpp     // BT/aL/BE/Bd
  ResourceManifest.h/.cpp// 内嵌 JSON（可放 qrc 或外部同名校验）
  ManagerInstaller.h/.cpp// A.c：ADB 等待/安装/版本核对
  SessionCleanup.h/.cpp  // aB
```

数据结构映射：`A.B{Name,Lun,Start,Count,Attributes}` → `struct PartitionRegion`；
`std::map<string,string>` 的 `Files/Hashes` → `QHash<QString,QString>`；
异常 → 抛 `RootError{code, message}`（用同一份中文文案）；进度 `y` → `QProgressCallback`。

### 9.4 验收清单（可在无设备环境先测）

| # | 用例 | 期望 |
|---|---|---|
| 1 | 资源清单任一文件篡改 | `BG.A()/BL.A()/Bm.A()` 立即失败，且不创建 Stage |
| 2 | 磁盘非 NTFS / 空闲 <3 GiB | 在进 9008 前失败 |
| 3 | 已有一台 9008 时点自动 Root | 抛"请在 Android 中识别"类错误，不发命令 |
| 4 | 进 9008 后拔插（端口变/实例变） | 下一次命令前失败，文案含"端口变化/设备变化" |
| 5 | 回读文件被截断 1 字节 | `"分区回读不完整"` / `"完整回读不符"`，后续写入与重启全部停止 |
| 6 | 生成文件写完后被改 1 字节 | 写前复核 `"生成镜像在核验后发生变化"` |
| 7 | AVB 公钥不是 OEM/TEST | `"现有 AVB 公钥不属于已核验的底层，停止修补"` |
| 8 | init_boot 已是未知 LKM 补丁 | `"已有未知 init 修补，停止叠加修改"` |
| 9 | 五代 loader 2.0.11.043 输出假 ERROR | 通过（且必须生成 `gen5_<tag>_program_check.json`）；换成旧 `port_trace.txt` 必须失败 |
| 10 | 五代高版本引导失败 | 自动降档到 2.0.02.083；两者都失败时报错含两套摘要 |
| 11 | 管理器已有更高版本 | 弹确认 → 卸载 → 重装 → `versionCode` 校验通过 |
| 12 | 全部成功 | 打印清理日志，`session_cleanup.json` 为 `cleaned`，XML/JSON/日志保留、`compat_*.img` 删除 |

---

## 附录 A：本文引用的关键代码位置（便于交叉核对）

| 主题 | 文件:行（反编译） |
|---|---|
| 四代计划 `BJ.A` | `B\BJ.cs:43-210` |
| 四代执行器 | `B\BJ.cs:825-1022` |
| 五代执行器 | `B\BJ.cs:1118-1265` |
| 无极执行器 | `B\BJ.cs:1351-1510` |
| 五代/无极 单分区写 | `B\BJ.cs:1085-1116`、`1316-1349` |
| 五代引导 | `B\BL.cs:307-382` |
| 无极引导 | `B\BM.cs:537-602` |
| 槽位切换 | `B\BP.cs:233-408` |
| AVB 解析/重签 | `B\BG.cs:99-458` |
| AVB 验签 | `B\BO.cs:88-224` |
| boot/init_boot/CPIO/LZ4 | `B\BH.cs:93-557` |
| ABL 平台证明 | `B\BC.cs:18-423` |
| OS4 校验 | `B\BN.cs:14-208` |
| 原系统签名 | `B\BB.cs:27-269` |
| 输出校验 at | `A\aT.cs:142-306` |
| 五代 trace 校验 BM | `B\BM.cs:19-175` |
| 清理 | `A\aB.cs:12-165` |
| 管理器安装 | `A\C.cs:640-827` |
| 进 9008 | `A\aG.cs:14-99` |
| 四代 Sahara | `A\aS.cs:12-97` |
| 端口等待 | `A\aR.cs:187-249` |
| misc/重启 | `A\aV.cs:335-423` |
| GPT 解析 | `A\b.cs:130-208` |
| UI 编排 | `A\D.cs:5141-5243`、`A\D.cs:5481-5607` |



