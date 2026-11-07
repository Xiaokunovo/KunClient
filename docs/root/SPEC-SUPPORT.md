# Y700Remote「一键免解 Root」资源与底层支撑规范（C++ 移植用）

- 逆向基线：Y700Remote **cold v3.2.3**（.NET Framework 4.8 / WinForms，单文件 exe + 资源目录），安装目录 `C:\Program Files\Y700Remote`。
- 反编译与字符串解密产物：`E:\flashtool\tmp\y700-decomp-clean`（命名空间 `A` / `B` / `a` / `b` / `C`，类名、方法名被混淆，字符串已解密为明文）。
- 本文给的是**资源清单 + 底层支撑**规范：路径解析、管理器 profile、`fh_loader.exe` / `QSaharaServer.exe` 调用与输出解析、设备/布局识别、工作目录与清理、内置/下载资源边界。根流程的页面级步骤只在与底层支撑有关处引用。
- 文中 `A.b`/`A.B` 等“类名.成员”写法与反编译源码一一对应；`<Base>` 恒等于 `AppDomain.CurrentDomain.BaseDirectory`（`A/B.cs:44`），即 `Y700Remote.exe` 所在目录，结尾带反斜杠。
- 版本/常量证据：会话/报告 schema 里 `application_version = "3.2.3"`（`B/BL.cs:506`、`B/BP.cs:1007`）；工作目录标记版本 `2.9.21`（`A/aB.cs:65`）；进程名 `Y700Remote.exe`（`A/aD.cs:44`）。

机型与内部 id：

| 代 | 机型 | 内部 model id | 识别前缀 | 根路线 |
|---|---|---|---|---|
| 四代 | Y700 四代 TB322FC | `y700_4` | `TB322` | ① 现场动态 Root（kptools/AVB，四代原生系统）② 预制分路 Root（RootCache 配套 init_boot/vbmeta/boot/abl） |
| 五代 | Y700 五代 TB323FU | `y700_5` | `TB323` | 内置 `bin/gen5-root` 的 efisp + LKM init_boot 修补（两套引导高→低降档） |
| 无极 | Y700 无极 TB324ZC | `y700_5g` | `TB324` | 内置 `bin/wuji-root` 的 ABL + efisp + LKM init_boot 修补 |

关键类职责（移植时的模块划分）：

| 混淆类 | 职责 |
|---|---|
| `A.b`（`A/B.cs`） | `<Base>`、SHA256、安全路径拼接、GPT 二进制解析、program/verify XML 生成、回读校验 |
| `A.A`（`A/A.cs`） | 资源描述结构 `{name,length,sha256}` |
| `A.a`（与 `A.A` 同文件 `A/A.cs:13`） | `rom_manifest.json` 模型（`firmware_name/programs/files/bundled/raw_xmls/patch_xmls/skip_labels`） |
| `A.C` / `Cd`（`A/C.cs`、`C/Cd.cs`） | 外部进程执行器（超时、stdout/stderr 合并、进度、退出码校验） |
| `at` / `aT`（`A/aT.cs`） | fh_loader 输出解析、ACK/SUCCESS 校验、Sahara 握手重试 |
| `aS`（`A/aS.cs`） | 四代 EDL 引导上传 + Firehose 探测（`loader.melf`） |
| `aG`（`A/aG.cs`） | 自动进入 9008（`adb reboot edl` / `su -c 'reboot edl'`，等待 COM） |
| `aB`（`A/aB.cs`） | 工作目录命名/标记/自动清理 |
| `aX`（`A/aX.cs`） | 四代“预制分路”Root 流程（RootCache → 9008 写入/回读/装管理器） |
| `A.c`（`A/C.cs`） | 四代整包刷写 + 管理器安装（`adb install`/版本核对/打开） |
| `BG` / `Bg`（`B/BG.cs`） | 动态 Root 管理器 profile、`bin/dynamic-root` 资源；AVB 解析/签名器 `Bg` |
| `BJ` / `Bj`（`B/BJ.cs`） | 四代现场 Root 构建（boot/init_boot/vbmeta/abl）；三代 Root 流程执行器 `Bj` |
| `BH`（`B/BH.cs`） | Android boot/init_boot 解析、CPIO、gzip/LZ4、LKM 注入、AVB footer 重建 |
| `BL`（`B/BL.cs`） | 五代资源目录、LKM 选择、GPT 约束、双版本引导降档 |
| `BM` / `Bm`（`B/BM.cs`） | 五代附加诊断容忍；无极资源目录/LKM 选择/引导/Sahara |
| `BP` / `Bp`（`B/BP.cs`） | A/B 槽位判定与 GPT 切槽（含切换写入） |
| `BU`/`BE`/`BD`/`BT`/`aL`（`B/BU.cs` 等） | 设备识别（ADB facts、机型注册表、布局锚点、UI 字段） |
| `BS`/`BR`/`Br`/`Bq`（`B/BS.cs` 等） | RootCache 校验/下载/离线导入/清理；`am`+`aM` 为 aria2 下载实现 |
| `BA`/`BN`/`ay`/`aZ`（`B/BA.cs`、`B/BN.cs`、`A/aY.cs`、`A/aZ.cs`） | 四代各系统分路元数据（`.358` / HyperOS4 v1 / `.259` / 多版本原厂） |

---

# 1 资源清单与路径解析

## 1.1 程序目录布局

```
<Base>\                                  ← Y700Remote.exe 所在目录
├─ Y700Remote.exe                        (2,839,040 B)
├─ loader.melf                           (1,697,740 B)  四代 EDL programmer（QSaharaServer -s 13:）
├─ rom_manifest.json                     四代整包清单（131 files / 119 programs / 23 bundled）
├─ root_profiles.json                    50 条 Root/恢复 profile（程序内嵌资源；此处磁盘副本不参与读取）
├─ root_objects.json                     69 条下载对象索引
├─ root_download.json                    下载基址 {"base_url":""}（24 B）
├─ root_download.local.json              ← 可选覆盖（不存在；≤4096 B，禁止重解析点）
├─ root_layout.bin                       24,576 B（四代固定 LUN0 GPT 锚点）
├─ root_system259.json / root_system358.json / root_hyperos4.json / root_stock_systems.json
├─ dynamic_root_tools.json / dynamic_trust.json / dynamic_restore.json / dynamic_legacy_init.json
├─ gen5_resources.json / wuji_resources.json
├─ download_catalog.json / rom_url.txt / 7zip_config.json
├─ bin\
│  ├─ adb.exe (5,220,352) / AdbWinApi.dll / AdbWinUsbApi.dll / fastboot.exe
│  ├─ fh_loader.exe (561,152)            ← 四代整包 / 四代 Root / 四代动态 Root
│  ├─ QSaharaServer.exe (176,128)        ← 四代 loader.melf 上传
│  ├─ 7zip\7z.exe / aria2\aria2c.exe / scrcpy\… / ndm\NeatDM.exe
│  ├─ dynamic-root\  13 个文件（四代动态 Root 工具 + 管理器 APK + LKM/init）
│  ├─ gen5-root\     23 个文件（五代双版本引导 + efisp + LKM + tools\）
│  └─ wuji-root\     15 个文件（无极引导 + ABL + efisp + LKM + tools\）
├─ RootCache\                            ← 运行时生成（当前安装不存在）
│  ├─ files\<sha256>.img | <sha256>.apk
│  └─ downloads\<sha256>.zip.partial (+ .aria2)
├─ logs\                                 ← 操作日志（<Base>\logs\yyyyMMdd_HHmmss_<kind>_<4hex>.log）
├─ drivers\qualcomm\…                    ← 9008 驱动（导入用）
├─ assets\ / licenses\ / tools\oplus.exe (15,490,784) ← 驱动安装器（与 Root 无关）
```

路径解析全部以 `<Base>` 为根；不存在“当前目录/PATH 查找”。`A.b.A(root, rel)` 统一做越界与重解析点检查（见 1.4）。

## 1.2 内置资源清单（安装目录已有）

以下三张表由 `dynamic_root_tools.json` / `gen5_resources.json` / `wuji_resources.json` 定义，程序启动相应流程时逐项检查 **文件存在 + 长度 + SHA256**（五代/无极还检查文件级 `ReparsePoint`；动态 Root 不检查重解析点，见 1.4 与 §6 风险）。全部为“随安装目录分发”，**不需要联网**。

### dynamic-root 内置工具（`bin/dynamic-root`，13 项）
| 相对路径 | 长度 | SHA256 |
|---|---:|---|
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


### gen5-root 内置资源（`bin/gen5-root`，23 项）
| 相对路径 | 长度 | SHA256 |
|---|---:|---|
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


### wuji-root 内置资源（`bin/wuji-root`，15 项）
| 相对路径 | 长度 | SHA256 |
|---|---:|---|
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


### 其它内置工具（`<Base>` 相对路径）
| 相对路径 | 长度 | SHA256 |
|---|---:|---|
| `loader.melf` | 1697740 | `18536b406f8cffac80de9dc9d6ac4bb8b075c5812e8a869b0f11f732ea0f27cd` |
| `bin/fh_loader.exe` | 561152 | `dea55ec366c9b9a85c6b16b91b6796d8bace3c834850d7307ae17cacb91c5145` |
| `bin/QSaharaServer.exe` | 176128 | `42a5cdd3daa1798099625962a569a72656f28dd7d408be0e532bb12ee35ec4aa` |
| `bin/gen5-root/tools/fh_loader.exe` | 481280 | `22507a0b28c2b4fb4fac227f06d8a504afc1ceeb7173920f9da7379f73bc5dba` |
| `bin/gen5-root/tools/QSaharaServer.exe` | 214016 | `f1274519d963995bb67bbf6394583b42c2b9182572fcb33b450bb818dc838dbd` |
| `bin/wuji-root/tools/fh_loader.exe` | 481280 | `22507a0b28c2b4fb4fac227f06d8a504afc1ceeb7173920f9da7379f73bc5dba` |
| `bin/wuji-root/tools/QSaharaServer.exe` | 214016 | `f1274519d963995bb67bbf6394583b42c2b9182572fcb33b450bb818dc838dbd` |
| `bin/adb.exe` | 5220352 | `6463a60aafbaac5944432c1fcbf3d06ae21e3dd1170464d6af305976bc3c8fdf` |
| `bin/aria2/aria2c.exe` | 5649408 | `be2099c214f63a3cb4954b09a0becd6e2e34660b886d4c898d260febfe9d70c2` |
| `bin/7zip/7z.exe` | 357376 | `b1e06a424f2e7e3b9a5bf676665bd14bc39785fbc48cfdcc54ab63c574de0b01` |
| `bin/fastboot.exe` | 2429080 | `b2d9cbff4ce9ae7eb448cfc831bafc867935f50f5be38f8f81057fd7eb3b8d86` |


> 说明：`bin\fh_loader.exe`（561,152 B）与五代/无极 `bin\{gen5-root|wuji-root}\tools\fh_loader.exe`（481,280 B）是**两个不同版本**，不可互换（参数集不同：前者用于四代，带 `--showpercentagecomplete`；后者用于五代/无极，同样带 `--showpercentagecomplete`，但探测 XML 用 `--noreset --skipstorageinit`）。`bin\QSaharaServer.exe`（176,128 B）与根目录 tools 下的 214,016 B 版本亦不同。

四代整包另有一组 23 个 `bundled` 资源（含 `loader.melf`、`bin\adb.exe`、`bin\aria2\aria2c.exe`、`bin\7zip\7z.exe`、`bin\scrcpy\*`、`drivers\qualcomm\*`、`bin\ndm\NeatDM.exe`、`bin\fastboot.exe`），由 `rom_manifest.json.bundled` 定义、在每次四代整包流程开始时整体校验（`A/B.cs:236-247`，报错“程序配套文件损坏或被替换：<name>。请重新完整解压程序包。”）。完整清单以该 JSON 为准。

## 1.3 下载型 Root 资源（执行“预制分路”Root 才需要）

四代预制 profile（`official_*` / `hyperos4v1` / `coloros6`）的 `init_boot.img` / `vbmeta.img` / `boot.img` / `abl.img` / `manager.apk` **不在安装目录**，由 RootCache 按需下载或离线导入。

### 1.3.1 数据源

- `root_profiles.json`（内置资源，`A/aW.cs:148-155`）：`aW[]`，50 条（31 条可用 + 19 条 placeholder），字段见 §2.1。
- `root_objects.json`（内置资源，`B/BS.cs:171-199`）：`BR[]`，69 条唯一对象；schema：

```jsonc
{
  "sha256": "<64 hex>",            // 解压后文件的 SHA256
  "length": 8388608,               // 解压后文件长度
  "archive_sha256": "<64 hex>",    // zip 包 SHA256
  "archive_length": 2152757,       // zip 包长度
  "object_name": "files/<sha256>.zip"   // 必须严格等于该格式
}
```

校验不变量（任一违反即抛“Root 下载资源索引重复或格式无效。”）：`sha256`/`archive_sha256` 均为小写 64 位 hex；`length>0`；`archive_length>0` 且 `archive_length <= length + 1,048,576`；`object_name == "files/" + sha256 + ".zip"`；`sha256` 唯一；数组长度 1..1024。
统计：69 个对象，解压后合计 **1,743,912,177 B（1.62 GiB）**，zip 合计 **324,536,377 B（309.5 MiB）**（附录 A 全表）。

每个 profile 的文件必须在索引中**按 sha256 命中且 length 一致**（`B/BS.cs:201-210`，否则“Root 选项与下载资源索引不匹配：<name>”）；同一 sha256 在不同 profile 中复用（例如 `.259` 的 A 槽 boot 三管理器共用一份）。

### 1.3.2 RootCache 布局与校验

缓存根：`<Base>\RootCache`（`B/BS.cs:250-273`；构造时逐级拒绝重解析点，越界抛“Root 缓存路径越界。”）。

| 路径 | 含义 |
|---|---|
| `RootCache\files\<sha256><ext>` | 已解压、已按 length/SHA256 校验的镜像/APK；`<ext>` 取 profile 文件扩展名小写（`.img` / `.apk`） |
| `RootCache\files\raw_<32 hex>.partial` | 解压临时文件（异常时清理；缓存清理时也删除） |
| `RootCache\downloads\<sha256>.zip.partial` | 下载中的压缩包（aria2 目标文件；完成也不改名） |
| `RootCache\downloads\<sha256>.zip.partial.aria2` | aria2 断点控制文件 |
| `RootCache\downloads\aria2_download.log` | aria2 日志（工作目录即 downloads） |

只允许 `.img` / `.apk` 两类 Root 资源（`B/BS.cs:158-169`，“Root 资源只支持镜像和管理器 APK。”）；`sha256` 非法或 `length<=0` 抛“Root 文件元数据无效。”。

下载流程（`B/BS.cs:430-519`，`Bq` 委托默认 `am.A`）：

1. 逐文件 `aw.A(profile, managerOnly)` 展开文件集（managerOnly 时只取 `apk_path` 对应的那一个文件），再与 `root_objects.json` 对账；
2. 命中 `RootCache\files\<sha256><ext>` 且长度/SHA256 一致 → 复用；
3. 否则若 `downloads\<sha256>.zip.partial` 已完整（长度+archive_sha256 匹配）→ 直接解压；否则用 aria2 下载 `new Uri(base_url, object_name)`；
4. 解压前校验 zip：**恰好 1 个条目、FullName == "payload.bin"、Length == profile 声明长度、CompressedLength <= archive_length**；
5. 流式解压同时算 SHA256，校验长度与哈希后 `File.Replace/Move` 到 `files\<sha256><ext>`（写失败清理 raw_*.partial）。

离线导入（`B/BS.cs:521-586`）：用户在 UI 选择“离线资源目录”，程序取该目录（若其下存在 `files` 子目录则自动下钻到 `files`），按 `<sha256>.zip` 逐文件查找；缺失抛“离线资源缺少所选方案的压缩文件：<sha256>.zip。请选择服务器上传目录或其 files 文件夹。”。校验逻辑与下载相同。

下载基址（`B/BR.cs:24-71`，`Br`）：

- 内置 `root_download.json` 形如 `{"base_url": ""}`；
- 运行时若存在 `<Base>\root_download.local.json`（≤4096 B、非重解析点，否则“Root 下载设置文件无效。”）则整份覆盖；
- `base_url` 必须为绝对 URI、**HTTPS**（仅本机回环允许 http）、无 userinfo/query/fragment、且以 `/` 结尾；为空抛“Root 下载服务器尚未配置。请先导入配套离线资源；配置 HTTPS 下载地址后即可按需下载。”

下载引擎（`A/aM.cs:17-320`，`am.A`）：内置 `bin\aria2\aria2c.exe`（校验“内置 Root 下载引擎缺失或被替换，请重新安装助手。”），隐藏进程 + 本机随机端口 JSON-RPC（`--rpc-listen-all=false --rpc-secret=<随机>`，`--console-log-level=error --file-allocation=none --auto-save-interval=1 --max-concurrent-downloads=1 --stop-with-process=<本进程 pid> --log=<workdir>\aria2_download.log`）；任务参数：`continue=true, auto-file-renaming=false, allow-overwrite=false, file-allocation=none, split=8, max-connection-per-server=8, min-split-size=4M, check-certificate=true, min-tls-version=TLSv1.2, connect-timeout=15, timeout=30, max-tries=4, retry-wait=3, user-agent=Y700Flash/2.2`；沿用 Windows 系统 HTTP 代理（非 http/https 代理时报“Windows 代理类型不受下载引擎支持”）；轮询 500 ms；`totalLength` 与声明不符抛“下载源返回大小发生变化或网页（N 字节），预期 M。”。

缓存租约与清理（`B/BS.cs:588-679`）：`BS.a(profile, managerOnly)` 在刷 Root/装管理器期间加全局锁并锁定全部文件句柄（`FileShare.Read`），期间禁止清缓存（“Root 资源正在刷机或安装管理器，完成后才能操作缓存。”或“Root 资源正在下载、导入或使用，请等待完成后再操作缓存。”）；未准备时抛“Root 资源尚未准备：<name>。请先下载或导入离线资源。”，缓存损坏抛“Root 缓存损坏：<name>。请重新下载或导入。”。缓存清理删除 files/downloads 中所有受管文件（含 `raw_*.partial`、`.aria2`），返回释放字节数；UI 状态串为“已缓存 n/N 个文件 · x/y MiB · 使用前核验”。

### 1.3.3 查找顺序总表（哪一个函数用哪种路径）

| 资源类别 | 解析函数 | 根目录 | 顺序/说明 |
|---|---|---|---|
| 四代动态 Root 工具（kptools/kpimg/apk/init/ko/msys/test-abl/aosp key） | `BG.A(name)`（`B/BG.cs:27-36`） | `bin\dynamic-root\` | 只允许单段文件名（拒绝 `/ \ : ..`，抛“修补工具路径无效”），不做重解析点检查 |
| 五代全部资源（双版本引导/efisp/LKM/tools） | `BL.A(rel)`（`B/BL.cs:120-125`）→ `ba.A(bin\gen5-root, rel)` | `bin\gen5-root\` | 允许子目录（`tools/fh_loader.exe`、`2.0.11.043/xbl_sc.elf`）；逐段安全校验 + 重解析点检查 |
| 无极全部资源（引导/ABL/efisp/LKM/tools） | `Bm.A(rel)`（`B/BM.cs:324-329`）→ `ba.A(bin\wuji-root, rel)` | `bin\wuji-root\` | 同上 |
| 四代预制 profile 的 img/apk | `aw.A(name)`（`A/aW.cs:165-181`）→ `BS.a(A.A)`（`B/BS.cs:275-279`） | `<Base>\RootCache\files\` | 以“文件名在所有非 placeholder profile 中唯一且 length/sha256 一致”为前提，否则“Root 文件没有唯一可信定义。<name>”；命中后查 `<sha256><ext>`，缺失报 1.3.2 的租约错误 |
| 四代整包 ROM 镜像 | `A.b.A(ImageDir, rel)`（`A/B.cs:79-91`）→ `A.b.A(rel, manifest)`（`A/B.cs:93-128`） | 用户选择的已解压 ROM 目录 | ROM 目录自动发现：在根及最多 3 层子目录中找唯一包含 `rawprogram_save_persist_unsparse0.xml` 的目录；0/多套抛“未找到唯一的第六版 image 目录。” |
| 驱动安装器 | `bH.A("tools/oplus.exe", 15490784, "57dc58…")`（`B/BH.cs:684-692`） | `<Base>\tools\oplus.exe` | 长度+SHA256 校验；失败“内置安装包缺失或校验失败，请重新安装助手：tools/oplus.exe” |

## 1.4 路径解析/校验函数差异（BG.A vs BL.A/Bm.A vs ba.A）

| | `BG.A(name)`（动态 Root） | `BL.A(rel)` / `Bm.A(rel)`（五代/无极） | `ba.A(root, rel)`（底层） |
|---|---|---|---|
| 允许子目录 | 否（出现 `/ \` 即拒绝） | 是 | 是 |
| 拒绝字符/形态 | 含 `:`、`..` → 抛“修补工具路径无效” | 空、含 `: \r \n \0 "`、绝对路径、空段、`.`/`..`、首尾空白、末尾 `.`、非法文件名字符 → “刷机包引用路径无效：<rel>” / “刷机包引用路径越界或无效：<rel>” | 同左 |
| 越界保护 | 仅靠单段限制 | 目标全路径必须以 `<root>\` 开头（忽略大小写），否则“刷机包引用路径越界” | 同左 |
| 重解析点 | **不检查** | 根目录/每一段已存在路径若为 ReparsePoint 即拒绝：“刷机包目录不能是符号链接或联接” / “刷机包文件不能经由符号链接：<rel>” | 同左 |
| 结果 | `Path.Combine(Folder,name)` | `Path.Combine(Folder, rel)` | `Path.GetFullPath(...)` |

`ba.A` 的根目录分别是 `bin\gen5-root`（五代）与 `bin\wuji-root`（无极）；相同的 `ba` 也被四代整包 XML 引用解析复用（`B/BA.cs:647-679`）。

## 1.5 校验时机

| 校验 | 何时 | 失败文案 |
|---|---|---|
| `BG.A()`：遍历 `dynamic_root_tools.json`（13 项） | 四代动态 Root 流程开始、管理器安装前 | “内置动态 Root 工具缺失或损坏：<name>”（**不检查** ReparsePoint） |
| `BL.A()`：遍历 `gen5_resources.json`（23 项） | 五代自动 Root 开始（`Bj.a`→`BL.A()`）、`Ba` 构造时 | “五代资源缺失或校验失败：<key>”；清单条数 <20 → “五代资源清单不完整。” |
| `BL.A()` 额外 efisp 检查 | 同上 | efisp.efi 必须 819200 B、SHA256=`efae…687d4`、PE 头合法（`PE\0\0`、machine=0xAA64、magic=0x20B、subsystem=10），否则“五代 EFI 文件长度、架构或校验不符。” |
| `Bm.A()`：遍历 `wuji_resources.json`（15 项） | 无极自动 Root 开始、`Ba` 构造时 | “无极资源缺失或校验失败：<key>”；条数 !=15 → “无极资源清单不完整。” |
| `Bm.A()` 额外 efisp/abl 检查 | 同上 | efisp 200704 B、SHA=`be36…6239`、PE 头；abl.img 1,048,576 B、SHA=`8c23…4a7b`、ELF 头（`\x7fELF`、class=1、data=1、e_machine=40），否则“无极 EFI 格式或固定校验值不符。”/“无极 ABL 容器或固定校验值不符。” |
| `aw.a(profile)` | 预制 Root 写前/装管理器前 | 逐文件 length+SHA256；失败“Root 配套文件缺失或损坏：<name>。请重新下载或导入配套资源。”；profile 被篡改抛“Root 选项与内置版本不一致。”；恢复选项无管理器抛“恢复原包选项没有需要安装的 Root 管理器。” |
| `A.b.a(manifest)` | 四代整包/整包内 Root/管理器安装 | 23 个 bundled 文件长度+SHA256，失败“程序配套文件损坏或被替换：<name>。请重新完整解压程序包。” |
| `root_objects.json` 结构 | 每次下载/导入/清理缓存 | 见 1.3.1 |

## 1.6 资源类错误消息汇总（C++ 需原样保留，UI/日志依赖）

- `Root 文件没有唯一可信定义。<name>`、`Root 配套路径无效。`、`Root 下载资源索引无效。`、`Root 下载资源索引重复或格式无效。`
- `Root 资源只支持镜像和管理器 APK。`、`Root 文件元数据无效。`、`Root 缓存路径越界。`、`Root 缓存目录无效。`、`Root 缓存不能使用符号链接或目录联接：<path>`
- `Root 选项与下载资源索引不匹配：<name>`、`同一 Root 资源的大小声明不一致。`、`Root 压缩资源大小或 SHA256 不符：<name>`、`Root 资源 ZIP 的结构或镜像大小不符：<name>`、`Root 解压数据超过预期大小：<name>`、`Root 解压镜像大小或 SHA256 不符：<name>`
- `Root 下载服务器尚未配置。请先导入配套离线资源；配置 HTTPS 下载地址后即可按需下载。`、`Root 下载地址须为 HTTPS 地址并以 / 结尾，不能包含账号密码、查询参数或片段。HTTP 仅用于本机测试。`
- `内置动态 Root 工具缺失或损坏：<name>`、`五代资源清单不完整。`、`五代资源缺失或校验失败：<key>`、`无极资源清单不完整。`、`无极资源缺失或校验失败：<key>`

---

# 2 管理器 profile 全集与字段语义

## 2.1 `aW` 数据模型（`A/aW.cs:14-80`，`root_profiles.json` 反序列化目标）

| 字段 | 类型 | 语义 / 约束 |
|---|---|---|
| `id` | string | profile 唯一 id（如 `z358_ksu330`、`restore_coloros6`、`dynamic_ksu`）。`aw.A(profile)` 会按 id 回查内置定义，逐字段比对，防止运行时篡改 |
| `label` | string | UI 显示名，如 `KernelSU 3.3.0 · LKM`、`APatch 11224`、`恢复原包` |
| `version_name` | string? | 管理器版本名（`v3.3.0` / `11224` / 恢复包描述） |
| `package_name` | string? | Android 包名；决定管理器类型与 APK 安装校验（见 2.6） |
| `init_path` | string? | 预制 Root 用的 init_boot 镜像相对名（RootCache 键），恢复类 profile 也有 |
| `vbmeta_path` | string? | vbmeta 镜像相对名 |
| `apk_path` | string? | 管理器 APK 相对名；对动态 profile 是 `bin/dynamic-root` 下的文件名（`ksu.apk` 等） |
| `boot_path` | string? | 预制 Root 需替换的 boot 镜像（GKI/APatch 路线才会写入 boot） |
| `abl_path` | string? | 配套 ABL（免解 BL 方案；`.259`/`.358`/hyperos4 有） |
| `superkey_path` | string? | APatch SuperKey 文件；当前数据全为 null，代码仅在非空时提示路径（`A/C.cs:823-826`） |
| `auth_mode` | string? | `official-signature-uid`（APatch）/`sukisu-official-only`（GKI SukiSU）；影响提示文案 |
| `version_code` | int | 安装后 `dumpsys package` 的 `versionCode` 核对值；0 表示不可核对（恢复类） |
| `mode` | string? | `LKM` / `GKI` / `APatch` / `Restore` / `preflight`（见 2.5） |
| `files` | `A.A[]` | 该 profile 全部文件 `{name,length,sha256}`；恢复类也带文件 |
| `placeholder` | bool | 占位项：无资源、UI 不可执行（19 条） |
| `restore_original` | bool | 恢复原包（不装管理器；`HasManager` 可仍有 APK 以还原自带 Root） |

派生属性：

- `HasManager = !string.IsNullOrEmpty(apk_path) && !string.IsNullOrEmpty(package_name)`；
- `ReplacementQuestion`：恢复类为“是否恢复 <version_name> 的原包初始状态？…”，更换类为“是否更换为 <KernelSU|杂鱼 SukiSU|APatch|label> <version>？”，其中 APatch 只显示 `version_code`，其余显示 `version_name.TrimStart('v','V')（version_code）`；
- `ToString()` 返回 `label`。

`root_profiles.json` 中还有一组**程序不消费**的验证元数据（`device_boot_tested`、`device_root_verified`、`validation_source`、`user_reported_test_date`、`public_key_sha256`、`RSA_signature_valid`、`top_and_footer_hash_match`、`other_vbmeta_descriptors_preserved`、`ramdisk_changes`、`module_and_loader_match_previously_downloaded_assets`），C++ 侧可作为注释保留，不参与校验。

## 2.2 四代动态 Root 的 3 个管理器（`BG.a`，`B/BG.cs:57-97`）

这 3 个 profile **不来自 JSON**，运行时按包名现场构造 `aW`：

| id | label | package_name | mode | version_code | version_name | apk_path（`BG.A` 解析 → `bin\dynamic-root\`） |
|---|---|---|---|---:|---|---|
| `dynamic_ksu` | `KernelSU 3.3.1 · LKM` | `me.weishu.kernelsu` | `LKM` | 32680 | `3.3.1` | `ksu.apk` |
| `dynamic_suki` | `SukiSU 4.2.0 · LKM` | `com.sukisu.ultra` | `LKM` | 40900 | `4.2.0` | `suki.apk` |
| `dynamic_apatch` | `APatch 11224` | `me.bmax.apatch` | `APatch` | 11224 | `11224` | `apatch.apk`；`auth_mode="official-signature-uid"` |

未匹配包名抛“未选择支持的管理器。”。四代动态 Root 的 `system_id` 运行期在 `Ba.A` 中回填为 `Bu.A(facts, [])` 的结果（通常 `coloros6`/`official_*`）。

## 2.3 五代 / 无极的管理器映射与 LKM 约束

五代（`BL.A(aW)`，`B/BL.cs:198-209`）：

| package_name | mode | 返回的 ko（`BL.A` → `bin\gen5-root\`） |
|---|---|---|
| `me.weishu.kernelsu` | LKM | `ksu-android16-6.12.ko`（404,928 B） |
| `com.sukisu.ultra` | LKM | `suki-android16-6.12.ko`（390,480 B） |
| `me.bmax.apatch` | 任意 | **不支持**：“五代 android16-6.12 先提供 KernelSU 与 SukiSU LKM；APatch 当前配套内核修补尚未核验，未进入9008。” |

无极（`Bm.A(aW)`，`B/BM.cs:405-425`）：`mode=="LKM"` 且 KSU/SukiSU 时分别返回 `bin\wuji-root\ksu-android16-6.12.ko` / `suki-android16-6.12.ko`；其他（含 APatch、GKI）抛“无极目前支持配套 KernelSU / SukiSU LKM；APatch 尚未核验，未请求进入9008。”。

管理器 APK 三代通用来源（动态/五代/无极）：`bin\dynamic-root\{ksu|suki|apatch}.apk`（`BG.a` 构造 profile 时给出）；**不经过 RootCache**。四代预制 profile 的 APK 才从 RootCache 取（`A/C.cs:795`）。

## 2.4 `root_profiles.json` 全量概览

统计：50 条 = 31 条有文件（24 条 root 类 + 7 条可用恢复类）+ 19 条 placeholder；`restore_original` 共 15 条（其中 8 条为 placeholder）；`HasManager` 25 条（24 条 root + `restore_coloros6`）。按系统分路：

| system_id | profile 数 | 说明 |
|---|---:|---|
| （无 system_id，id=original/ksu330/suki420） | 3 | ColorOS 6 兜底（`root_profiles/original\|ksu330\|suki420`），配合旧版第六版流程 |
| `coloros6` | 1 | `restore_coloros6`（恢复原包，自带 KSU 3.2.5 管理器） |
| `official_1.5.10.259` | 5 | KSU/SukiSU(LKM)/SukiSU(GKI 40811)/APatch + 恢复 |
| `official_1.5.10.358` | 5 | 同上；A 槽优先、可核验 B 槽 |
| `official_1.5.10.229` | 5 | KSU/SukiSU(LKM)/APatch + GKI placeholder + 恢复；需完整原包 |
| `official_1.5.10.117` | 5 | 同上 |
| `official_1.5.10.063` | 5 | 同上 |
| `hyperos4v1` | 5 | KSU/SukiSU(LKM)/SukiSU(GKI)/APatch + 恢复（OS4 移植） |
| `official_1.1.11.263/.202/.120`、`coloros401mini`、`coloros3009008`、`coloros502guf`、`coloros210guf`、`hyperos307` | 各 1 | 仅 placeholder（待补资源），不可执行 |

各 profile 的文件名/长度见下表（SHA256 见 `root_profiles.json` 原文件或附录 A 对应对象）：

### root_profiles.json 全量（50 条）
| id | system_id | mode | label | package_name | version_code | 类型 | files |
|---|---|---|---|---|---:|---|---|
| `original` | — | — | KernelSU 3.2.5 · LKM | me.weishu.kernelsu | 32525 | root | root_profiles/original/init_boot.img(8388608), root_profiles/original/vbmeta.img(8896), manager.apk(9083665) |
| `ksu330` | — | — | KernelSU 3.3.0 · LKM | me.weishu.kernelsu | 32601 | root | root_profiles/ksu330/init_boot.img(8388608), root_profiles/ksu330/manager.apk(10777987), root_profiles/ksu330/vbmeta.img(8896) |
| `suki420` | — | — | SukiSU 4.2.0 · LKM | com.sukisu.ultra | 40900 | root | root_profiles/suki420/init_boot.img(8388608), root_profiles/suki420/manager.apk(14084162), root_profiles/suki420/vbmeta.img(8896) |
| `z259_ksu330` | official_1.5.10.259 | LKM | KernelSU 3.3.0 · LKM | me.weishu.kernelsu | 32601 | root | root_profiles/zuxos259/z259_ksu330/boot.img(100663296), root_profiles/zuxos259/z259_ksu330/init_boot.img(8388608), root_profiles/zuxos259/z259_ksu330/manager.apk(10777987), root_profiles/zuxos259/z259_ksu330/vbmeta.img(12288), root_profiles/zuxos259/common/abl.img(1048576) |
| `z259_suki420` | official_1.5.10.259 | LKM | SukiSU 4.2.0 · LKM | com.sukisu.ultra | 40900 | root | root_profiles/zuxos259/z259_suki420/boot.img(100663296), root_profiles/zuxos259/z259_suki420/init_boot.img(8388608), root_profiles/zuxos259/z259_suki420/manager.apk(14084162), root_profiles/zuxos259/z259_suki420/vbmeta.img(12288), root_profiles/zuxos259/common/abl.img(1048576) |
| `z259_sukigki` | official_1.5.10.259 | GKI | SukiSU 4.1.3 · GKI | com.sukisu.ultra | 40811 | root | root_profiles/zuxos259/z259_sukigki/boot.img(100663296), root_profiles/zuxos259/z259_sukigki/init_boot.img(8388608), root_profiles/zuxos259/z259_sukigki/manager.apk(12291672), root_profiles/zuxos259/z259_sukigki/vbmeta.img(12288), root_profiles/zuxos259/common/abl.img(1048576) |
| `z259_apatch` | official_1.5.10.259 | APatch | APatch 11224 | me.bmax.apatch | 11224 | root | root_profiles/zuxos259/z259_apatch/boot.img(100663296), root_profiles/zuxos259/z259_apatch/init_boot.img(8388608), root_profiles/zuxos259/z259_apatch/manager.apk(6569091), root_profiles/zuxos259/z259_apatch/vbmeta.img(12288), root_profiles/zuxos259/common/abl.img(1048576) |
| `pending_official_1.1.11.263` | — | — | ZUXOS 1.1.11.263 · 暂无更新文件 | — | 0 | placeholder | — |
| `pending_official_1.1.11.202` | — | — | ZUXOS 1.1.11.202 · 暂无更新文件 | — | 0 | placeholder | — |
| `pending_official_1.1.11.120` | — | — | ZUXOS 1.1.11.120 · 暂无更新文件 | — | 0 | placeholder | — |
| `pending_coloros401mini` | — | — | ColorOS 16.0.9 · 401 mini · 暂无更新文件 | — | 0 | placeholder | — |
| `pending_coloros3009008` | — | — | ColorOS 16.0.8.300 · c16-300-9008 · 暂无更新文件 | — | 0 | placeholder | — |
| `pending_coloros502guf` | — | — | ColorOS 16.0.3.502 · Guf296 · 一加 Pad2 Pro · 暂无更新文件 | — | 0 | placeholder | — |
| `pending_coloros210guf` | — | — | ColorOS 16.0.210 · GUF296 · 双击亮屏修复 · 暂无更新文件 | — | 0 | placeholder | — |
| `pending_hyperos307` | — | — | HyperOS 3.0.7 · 9008 线刷 · 暂无更新文件 | — | 0 | placeholder | — |
| `z229_ksu330` | official_1.5.10.229 | LKM | KernelSU 3.3.0 · LKM | me.weishu.kernelsu | 32601 | root | root_profiles/zuxos_multi/z229_ksu330/boot.img(100663296), root_profiles/zuxos_multi/z229_ksu330/init_boot.img(8388608), root_profiles/zuxos_multi/z229_ksu330/vbmeta.img(12288), root_profiles/zuxos_multi/z229_ksu330/manager.apk(10777987), root_profiles/zuxos_multi/common/abl.img(1048576) |
| `z229_suki420` | official_1.5.10.229 | LKM | SukiSU 4.2.0 · LKM | com.sukisu.ultra | 40900 | root | root_profiles/zuxos_multi/z229_suki420/boot.img(100663296), root_profiles/zuxos_multi/z229_suki420/init_boot.img(8388608), root_profiles/zuxos_multi/z229_suki420/vbmeta.img(12288), root_profiles/zuxos_multi/z229_suki420/manager.apk(14084162), root_profiles/zuxos_multi/common/abl.img(1048576) |
| `z229_apatch` | official_1.5.10.229 | APatch | APatch 11224 | me.bmax.apatch | 11224 | root | root_profiles/zuxos_multi/z229_apatch/boot.img(100663296), root_profiles/zuxos_multi/z229_apatch/init_boot.img(8388608), root_profiles/zuxos_multi/z229_apatch/vbmeta.img(12288), root_profiles/zuxos_multi/z229_apatch/manager.apk(6569091), root_profiles/zuxos_multi/common/abl.img(1048576) |
| `z229_gki_pending` | official_1.5.10.229 | GKI | SukiSU · GKI | — | 0 | placeholder | — |
| `z117_ksu330` | official_1.5.10.117 | LKM | KernelSU 3.3.0 · LKM | me.weishu.kernelsu | 32601 | root | root_profiles/zuxos_multi/z117_ksu330/boot.img(100663296), root_profiles/zuxos_multi/z117_ksu330/init_boot.img(8388608), root_profiles/zuxos_multi/z117_ksu330/vbmeta.img(65536), root_profiles/zuxos_multi/z117_ksu330/manager.apk(10777987), root_profiles/zuxos_multi/common/abl.img(1048576) |
| `z117_suki420` | official_1.5.10.117 | LKM | SukiSU 4.2.0 · LKM | com.sukisu.ultra | 40900 | root | root_profiles/zuxos_multi/z117_suki420/boot.img(100663296), root_profiles/zuxos_multi/z117_suki420/init_boot.img(8388608), root_profiles/zuxos_multi/z117_suki420/vbmeta.img(65536), root_profiles/zuxos_multi/z117_suki420/manager.apk(14084162), root_profiles/zuxos_multi/common/abl.img(1048576) |
| `z117_apatch` | official_1.5.10.117 | APatch | APatch 11224 | me.bmax.apatch | 11224 | root | root_profiles/zuxos_multi/z117_apatch/boot.img(100663296), root_profiles/zuxos_multi/z117_apatch/init_boot.img(8388608), root_profiles/zuxos_multi/z117_apatch/vbmeta.img(65536), root_profiles/zuxos_multi/z117_apatch/manager.apk(6569091), root_profiles/zuxos_multi/common/abl.img(1048576) |
| `z117_gki_pending` | official_1.5.10.117 | GKI | SukiSU · GKI | — | 0 | placeholder | — |
| `z063_ksu330` | official_1.5.10.063 | LKM | KernelSU 3.3.0 · LKM | me.weishu.kernelsu | 32601 | root | root_profiles/zuxos_multi/z063_ksu330/boot.img(100663296), root_profiles/zuxos_multi/z063_ksu330/init_boot.img(8388608), root_profiles/zuxos_multi/z063_ksu330/vbmeta.img(65536), root_profiles/zuxos_multi/z063_ksu330/manager.apk(10777987), root_profiles/zuxos_multi/common/abl.img(1048576) |
| `z063_suki420` | official_1.5.10.063 | LKM | SukiSU 4.2.0 · LKM | com.sukisu.ultra | 40900 | root | root_profiles/zuxos_multi/z063_suki420/boot.img(100663296), root_profiles/zuxos_multi/z063_suki420/init_boot.img(8388608), root_profiles/zuxos_multi/z063_suki420/vbmeta.img(65536), root_profiles/zuxos_multi/z063_suki420/manager.apk(14084162), root_profiles/zuxos_multi/common/abl.img(1048576) |
| `z063_apatch` | official_1.5.10.063 | APatch | APatch 11224 | me.bmax.apatch | 11224 | root | root_profiles/zuxos_multi/z063_apatch/boot.img(100663296), root_profiles/zuxos_multi/z063_apatch/init_boot.img(8388608), root_profiles/zuxos_multi/z063_apatch/vbmeta.img(65536), root_profiles/zuxos_multi/z063_apatch/manager.apk(6569091), root_profiles/zuxos_multi/common/abl.img(1048576) |
| `z063_gki_pending` | official_1.5.10.063 | GKI | SukiSU · GKI | — | 0 | placeholder | — |
| `hyper4_ksu330` | hyperos4v1 | LKM | KernelSU 3.3.0 · LKM | me.weishu.kernelsu | 32601 | root | root_profiles/hyperos4v1/hyper4_ksu330/boot.img(100663296), root_profiles/hyperos4v1/hyper4_ksu330/init_boot.img(8388608), root_profiles/hyperos4v1/hyper4_ksu330/vbmeta.img(6912), root_profiles/hyperos4v1/hyper4_ksu330/manager.apk(10777987), root_profiles/hyperos4v1/source/abl.img(1048576) |
| `hyper4_suki420` | hyperos4v1 | LKM | SukiSU 4.2.0 · LKM | com.sukisu.ultra | 40900 | root | root_profiles/hyperos4v1/hyper4_suki420/boot.img(100663296), root_profiles/hyperos4v1/hyper4_suki420/init_boot.img(8388608), root_profiles/hyperos4v1/hyper4_suki420/vbmeta.img(6912), root_profiles/hyperos4v1/hyper4_suki420/manager.apk(14084162), root_profiles/hyperos4v1/source/abl.img(1048576) |
| `hyper4_sukigki40811` | hyperos4v1 | GKI | SukiSU 4.1.3 · GKI | com.sukisu.ultra | 40811 | root | root_profiles/hyperos4v1/hyper4_sukigki40811/boot.img(100663296), root_profiles/hyperos4v1/hyper4_sukigki40811/init_boot.img(8388608), root_profiles/hyperos4v1/hyper4_sukigki40811/vbmeta.img(6912), root_profiles/hyperos4v1/hyper4_sukigki40811/manager.apk(12291672), root_profiles/hyperos4v1/source/abl.img(1048576) |
| `hyper4_apatch11224` | hyperos4v1 | APatch | APatch 11224 | me.bmax.apatch | 11224 | root | root_profiles/hyperos4v1/hyper4_apatch11224/boot.img(100663296), root_profiles/hyperos4v1/hyper4_apatch11224/init_boot.img(8388608), root_profiles/hyperos4v1/hyper4_apatch11224/vbmeta.img(6912), root_profiles/hyperos4v1/hyper4_apatch11224/manager.apk(6569091), root_profiles/hyperos4v1/source/abl.img(1048576) |
| `restore_coloros6` | coloros6 | Restore | 恢复原版 | me.weishu.kernelsu | 32525 | restore | root_profiles/original/init_boot.img(8388608), root_profiles/original/vbmeta.img(8896), manager.apk(9083665) |
| `restore_official_1.5.10.259` | official_1.5.10.259 | Restore | 恢复原版 | — | 0 | restore | root_profiles/restore/official_1.5.10.259/boot.img(100663296), root_profiles/restore/official_1.5.10.259/init_boot.img(8388608), root_profiles/restore/official_1.5.10.259/vbmeta.img(12288), root_profiles/restore/official_1.5.10.259/abl.img(1048576) |
| `restore_official_1.5.10.229` | official_1.5.10.229 | Restore | 恢复原版 | — | 0 | restore | root_profiles/restore/official_1.5.10.229/boot.img(100663296), root_profiles/restore/official_1.5.10.229/init_boot.img(8388608), root_profiles/restore/official_1.5.10.229/vbmeta.img(12288) |
| `restore_official_1.5.10.117` | official_1.5.10.117 | Restore | 恢复原版 | — | 0 | restore | root_profiles/restore/official_1.5.10.117/boot.img(100663296), root_profiles/restore/official_1.5.10.117/init_boot.img(8388608), root_profiles/restore/official_1.5.10.117/vbmeta.img(65536) |
| `restore_official_1.5.10.063` | official_1.5.10.063 | Restore | 恢复原版 | — | 0 | restore | root_profiles/restore/official_1.5.10.063/boot.img(100663296), root_profiles/restore/official_1.5.10.063/init_boot.img(8388608), root_profiles/restore/official_1.5.10.063/vbmeta.img(65536) |
| `restore_hyperos4v1` | hyperos4v1 | Restore | 恢复原版 | — | 0 | restore | root_profiles/restore/hyperos4v1/boot.img(100663296), root_profiles/restore/hyperos4v1/init_boot.img(8388608), root_profiles/restore/hyperos4v1/vbmeta.img(6912), root_profiles/restore/hyperos4v1/abl.img(1048576) |
| `restore_official_1.1.11.263` | official_1.1.11.263 | Restore | 恢复原版 | — | 0 | placeholder | — |
| `restore_official_1.1.11.202` | official_1.1.11.202 | Restore | 恢复原版 | — | 0 | placeholder | — |
| `restore_official_1.1.11.120` | official_1.1.11.120 | Restore | 恢复原版 | — | 0 | placeholder | — |
| `restore_coloros401mini` | coloros401mini | Restore | 恢复原版 | — | 0 | placeholder | — |
| `restore_coloros3009008` | coloros3009008 | Restore | 恢复原版 | — | 0 | placeholder | — |
| `restore_coloros502guf` | coloros502guf | Restore | 恢复原版 | — | 0 | placeholder | — |
| `restore_coloros210guf` | coloros210guf | Restore | 恢复原版 | — | 0 | placeholder | — |
| `restore_hyperos307` | hyperos307 | Restore | 恢复原版 | — | 0 | placeholder | — |
| `z358_ksu330` | official_1.5.10.358 | LKM | KernelSU 3.3.0 · LKM | me.weishu.kernelsu | 32601 | root | root_profiles/zuxos358/z358_ksu330/boot.img(100663296), root_profiles/zuxos358/z358_ksu330/init_boot.img(8388608), root_profiles/zuxos358/z358_ksu330/vbmeta.img(65536), root_profiles/zuxos358/z358_ksu330/manager.apk(10777987), root_profiles/zuxos358/common/abl.img(1048576) |
| `z358_suki420` | official_1.5.10.358 | LKM | SukiSU 4.2.0 · LKM | com.sukisu.ultra | 40900 | root | root_profiles/zuxos358/z358_suki420/boot.img(100663296), root_profiles/zuxos358/z358_suki420/init_boot.img(8388608), root_profiles/zuxos358/z358_suki420/vbmeta.img(65536), root_profiles/zuxos358/z358_suki420/manager.apk(14084162), root_profiles/zuxos358/common/abl.img(1048576) |
| `z358_sukigki` | official_1.5.10.358 | GKI | SukiSU 4.1.3 · GKI | com.sukisu.ultra | 40811 | root | root_profiles/zuxos358/z358_sukigki/boot.img(100663296), root_profiles/zuxos358/z358_sukigki/init_boot.img(8388608), root_profiles/zuxos358/z358_sukigki/vbmeta.img(65536), root_profiles/zuxos358/z358_sukigki/manager.apk(12291672), root_profiles/zuxos358/common/abl.img(1048576) |
| `z358_apatch` | official_1.5.10.358 | APatch | APatch 11224 | me.bmax.apatch | 11224 | root | root_profiles/zuxos358/z358_apatch/boot.img(100663296), root_profiles/zuxos358/z358_apatch/init_boot.img(8388608), root_profiles/zuxos358/z358_apatch/vbmeta.img(65536), root_profiles/zuxos358/z358_apatch/manager.apk(6569091), root_profiles/zuxos358/common/abl.img(1048576) |
| `restore_official_1.5.10.358` | official_1.5.10.358 | Restore | 恢复原版 | — | 0 | restore | root_profiles/zuxos358/restore_official_1.5.10.358/boot.img(100663296), root_profiles/zuxos358/restore_official_1.5.10.358/init_boot.img(8388608), root_profiles/zuxos358/restore_official_1.5.10.358/vbmeta.img(65536), root_profiles/zuxos358/restore_official_1.5.10.358/abl.img(1048576) |


> 预制 profile 的 `init_boot.img` 统一 8,388,608 B；`vbmeta.img` 为 12,288 B（`.259` 系）或 65,536 B（`.358`/multi/restore）或 6,912 B（hyperos4）；`boot.img` 统一 100,663,296 B；`abl.img` 统一 1,048,576 B；`manager.apk` 6.5–14 MB。

## 2.5 `mode` 与内核/管理器匹配（KMI）选择逻辑

`mode` 是 profile 唯一的“根实现方式”开关：

| mode | 含义 | 写入分区（四代 `Bb.A`，`B/BB.cs:174-200`） | 内核要求 |
|---|---|---|---|
| `LKM` | 只改 init_boot ramdisk（注入 `init.real` + `kernelsu.ko`），boot/vbmeta 视签名路线 | legacy：`boot,init_boot,vbmeta,abl`；非 legacy 且 boot 未变：`init_boot,vbmeta`；boot 变：`boot,init_boot,vbmeta` | 原内核（四代 6.6.118-android15-8…） |
| `GKI` | 替换 GKI boot（内含新内核）+ init_boot + vbmeta | 同上（boot 必变） | 必须运行配套 GKI：`6.6.102-android15-8zakozako`；否则“当前未运行配套 GKI 内核…” |
| `APatch` | 用 kptools 给原内核打 KP1158 补丁，再走 boot/vbmeta/init_boot | 同上 | 原内核且内核中有/可还原 KP1158 标记 |
| `Restore` | 恢复原包 init_boot/vbmeta(/boot/abl) | 同 profile `files` | 按系统分路 |
| `preflight` | 仅用于“识别/前置核验”的临时 profile（`A/aX.cs:644-647`、`B/BA.cs:114`），不写盘 | — | — |

四代动态 Root 的 `KMI`（内核模块接口）判定顺序（`B/BJ.cs:100-160`）：

1. 从实际 boot 镜像提取内核（`BH.B`：Android boot header v4，`ANDROID!`、`header_version==4`、`kernel_size=boot[8]`、`ramdisk_size=boot[12]==0`、`boot[1580]==0`），内核字节位于镜像偏移 4096；
2. 计算内核 SHA256，若 `!= StockKernelHash (55d1056dd3d11e8cb5ab069a6ccb041731a5d03daadcca6d611fe1f8b3952b05)`，要求内核中能找到 `KP1158\0\0` 标记，否则“实际内核二进制与内置驱动未验证匹配，停止修补；没有按版本名称猜测。”；
3. KP1158 存在时先 `kptools -u` 还原，还原结果必须等于 StockKernelHash；若不等，则用 `dynamic_restore.json`（`input_sha256=748d8518…`、`output_sha256=55d1056d…`、`length=36,731,392`、`patches[44]` 逐字节 `{offset,before,after}`）精确回补并再次校验；失败抛“APatch 还原后的原始内核未匹配，停止操作”/“内核精确还原记录不一致”/“原始内核精确还原 SHA256 未通过，停止操作”；
4. `mode==APatch`：`kptools -p -i <kernel> -k <kpimg> -o <patched>`，校验补丁后内核含 KP1158 且 `+8..+11 == 00 03 0D 00`、`+232..+327` 全 0，否则“APatch 官方补丁认证字段不符”；
5. 其他 pattern（`LKM`）不改内核，只改 init_boot。

五代/无极的内核门槛（`B/BL.cs:136-168`、`B/BM.cs:340-370`）：

- 机型必须为 `TB323FU` / `TB324ZC`（含 SKU 等 7 个属性键交叉验证）；
- `uname -r` 必须匹配 `\A6\.12\.[0-9]+-android16-[0-9]+(?:[-+].*)?\z`；
- `coldtool.kernel.page_size`（`getconf PAGE_SIZE`）必须 `== 4096`（“五代当前配套 LKM 为 4 KiB 页大小…”/“无极需要确认 4 KiB 内核页大小…”）；
- 若 `ro.product.cpu.abi` 存在则必须 `arm64-v8a`；
- 另要求 Android 已启动（`sys.boot_completed==1`）、非 recovery/sideload、ADB 已授权。

四代预制分路的内核门槛：

- `.259`（`A/aY.cs:38-61`）：fingerprint 匹配 `ZUXOS[-_]1.5.10.259`；`uname -r` 含 `6.6.118-android15-8`（LKM/APatch）或 `6.6.102-android15-8zakozako`（GKI，且 GKI 必须后一种）；
- `.358`（`B/BA.cs:89-118`）：fingerprint `ZUXOS[-_]1.5.10.358`；内核**精确等于**两种之一：`6.6.118-android15-8-g350f378eb496-ab14943902-4k`（原内核）、`6.6.102-android15-8zakozako`（GKI）；
- `hyperos4v1`（`B/BN.cs:186-208`）：同 `.358` 的两种内核字符串；
- multi `.229/.117/.063`（`A/aZ.cs:69-86`）：fingerprint 对应版本 + `uname -r` 精确等于 `root_stock_systems.json.kernel_release`（`.229`→`6.6.118-…-4k`；`.117/.063`→`6.6.89-android15-8-g14220ae4ce65-ab13680582-4k`）；
- 四代整包后的管理器安装：A 槽要求内核含 `6.6.118-android15-8`；ADB `uname -r` 不含则“ADB 设备的内核不是此第六版，停止管理器安装，请核对连接的平板。”。

## 2.6 APK / ko / init 映射与补丁产物

### 2.6.1 四代动态 Root（`BJ.A` + `BH`，`B/BJ.cs:43-210`、`B/BH.cs`）

输入分区：`vbmeta`、`boot`、`recovery`、`init_boot`、`abl`（可选 `pvmfw`）。
产物（写入 stage 的 `root_<partition>.bin`，仅生成 `Bb.A` 允许的集合）：

| 产物 | 生成规则 |
|---|---|
| `root_init_boot.bin` | CPIO 注入：新 `init` = `bin\dynamic-root\ksuinit\|sukiinit`（mode 33256/0100750），`kernelsu.ko` = `ksu.ko\|suki.ko`（mode 33188/0100644），原 `init` 改名 `init.real`；gzip 或 LZ4-legacy 原样重压缩；重建 AVB footer（`AVBf`，original_image_size/vbmeta_offset/vbmeta_size 字段） |
| `root_boot.bin` | 仅当内核发生变化（APatch patch 或 GKI）：boot 头部 `kernel_size` 更新，kernel 替换为新内核，`BH.A` 重建 AVB footer；否则不生成 |
| `root_vbmeta.bin` | 更新 vbmeta 中 `init_boot`（以及 boot，若变）的 hash descriptor，需要时替换 chain descriptor 公钥为 AOSP test key，再用 `aosp-test-avb.xml` 重新计算 vbmeta header/auth 签名 |
| `root_abl.bin` | 当前 ABL 不可信且非 legacy 路线时，用 `bin\dynamic-root\test-abl.bin`（1,048,576 B，SHA=`c086aba5…`）替换 |

ABL 信任判定（`B/BJ.cs:74-99`）：

1. 现 ABL SHA256 ∈ `dynamic_trust.json.abl_sha256`（`e7062378…`、`890fbb34…`、`c086aba5…`）→ 保留；
2. 或命中 `BK` 组合（abl=`bae0d9fe…` 且 vbmeta_system=`91cc44a5…`）→ 保留；
3. 或命中 `Bk` 组合（abl=`811489f0…` 且 vbmeta_system=`5d71d9f1…`）→ 保留；
4. 否则若为 OS4 移植（`BN.A(abl)`，ABL SHA=`64fbd81f56e466802ff388ce064ac25cd13352d8bda93efae061a295bf774d84`）→ 走 OS4 专用核验（`BN.a`：vendor_boot 必须 100,663,296 B 且 SHA=`311cbe47…`，vbmeta chain 描述符必须为 init_boot/dtbo/pvmfw/vendor_boot + boot/recovery/vbmeta_system）；
5. 否则若存在 `Bb`（四代原系统签名上下文）→ 用 test-abl 替换；无上下文则“当前 ABL 的签名/回滚兼容性未验证，不能自动套用免解 BL 路线。”。

AVB 公钥约束：现有 vbmeta 的 chain/公钥哈希只允许 `OemKeyHash`= `7b34b55104c8f0f48ae3763b1b20990aa9f8f5f0dffb838d7e31ef506c819281` 或 `TestKeyHash`=`7728e30f50bfa5cea165f473175a08803f6a8346642b5aa10913e9d9e6defef6`，否则“现有 AVB 公钥不属于已核验的底层，停止修补”。重签名用 `bin\dynamic-root\aosp-test-avb.xml`（RSA-4096 `RSAKeyValue` 明文 XML），签名算法 `RSASSA-PKCS1-v1_5 + SHA-256`，AOSP 测试公钥 blob 的 SHA256 必须等于 TestKeyHash（否则“公开 AOSP 测试密钥不匹配”）。

已有 Root 检测/叠加限制（`BH.A`/`BH.a`/`BH.d`）：若 ramdisk 已有 `init.real`，其 `init` 必须是 `ksuinit`/`sukiinit` 之一，或命中 `dynamic_legacy_init.json` 记录（`image_sha256=d3cb6a5e…`、`init_sha256=e015304b…`、`original_init_sha256=76ed01a2…`、`module_sha256=5933eca4…`），否则“已有未知 init 修补，停止叠加修改”；`kernelsu.ko` 内容必须等于所选 ko，否则“未知内核模块注入，停止修改”。

### 2.6.2 五代 / 无极（`BH.A(initBoot, profile, koPath)` / `BH.a`）

- 只支持 `mode=="LKM"`；ko 路径必须等于 `BL.A(profile)`/`Bm.A(profile)` 的结果（五代要求 `==`，`B/BH.cs:389`，否则“五代 init_boot 长度或配套修补方案无效。”）；
- 原 `init` 必须是 AArch64 ELF（`\x7fELF`、`e_machine==183`），否则“<五代|无极>原始 init 不是可核验的 AArch64 ELF，停止修补。”；
- 修补后校验：镜像长度不变、`init.real` 数据与原 `init` 完全一致、`init` SHA256 == `ksuinit|sukiinit`、`kernelsu.ko` SHA256 == 所选 ko、其余 CPIO 条目名字/数据/字段逐项不变，否则“生成镜像中的原始 init 或管理器模块不匹配。”/“修补意外改变其他 ramdisk 条目。”；
- **不重建 AVB footer**（五代/无极走 efisp 免解，不改 vbmeta），返回与分区同长（GPT `count*4096`）的镜像，代码检查长度一致（“五代生成镜像与所选槽位容量不符。”）。

CPIO/压缩细节（`B/BH.cs:141-366`）：newc `070701`、13 个 8-hex 字段、名字在 +110、4 字节对齐、末尾 512 对齐、必须 `TRAILER!!!`；支持 gzip（`1f 8b`）与 LZ4 legacy（magic `0x184C2102`，块大小 ≤8 MiB，重打包时仅 literal 块）；`init_boot` 头为 Android boot header v4（`ramdisk_size` 在 +12，`kernel_size` 在 +8 必须为 0）。

### 2.6.3 管理器安装（四代、`A/C.cs:655-827`）

- 目标槽位参数只允许 `null`/`"a"`/`"b"`；`"b"` 仅 `BA.A(system_id)`（`.358`）允许，否则“此系统的 Root 更新只允许 A 槽。”；
- 等待 10 分钟内 ADB 单设备 `device` 且 `sys.boot_completed==1`，序列号与刷前一致（否则“系统启动后 ADB 序列号发生变化…”）；
- 安装：`adb -s <serial> install -r "<apk>"`（180 s；`P_4` 为真即“仅装管理器”场景时用绝对 APK 路径）；输出不含 `Success` 时，若含 `VERSION_DOWNGRADE`/`UPDATE_INCOMPATIBLE` 则二次确认后 `uninstall <pkg>` + `install`；
- 版本核对：`adb shell dumpsys package <pkg>` 必须匹配 `versionCode=<profile.version_code>\b`，否则“管理器版本核对失败，请查看平板。”；
- 启动：`adb shell monkey -p <pkg> -c android.intent.category.LAUNCHER 1`；
- APatch 追加提示：`auth_mode=="official-signature-uid"` 时提示无需 SuperKey；`superkey_path` 非空时打印本地路径。

### 2.6.4 四代原系统签名分路（`Bb`，`B/BB.cs:66-219`）

- `Legacy = firmware_version < 1.5.10.183`（`Version` 比较）；
- 原系统版本从 `ro.build.fingerprint` 的 `ZUXOS[-_]<a.b.c.d>` 提取；同时用 `ro.build.display.id` + `ro.build.version.incremental` 的 4 段版本号交叉校验，冲突抛“四代原系统版本属性冲突，停止自动签名。”；
- 校验所选槽位的 `vbmeta_system` 内 AVB 属性描述符：`*.fingerprint` 必须匹配 `^Lenovo/TB322FC(?:[_/]|:)`，并从中提取 ZUXOS 版本，必须与 `Bb.Firmware` 相等，否则“Android 识别版本与所选槽位的签名系统版本不符；未开始刷写。”；
- 写入分区集合由 `(Legacy, BootChanged)` 决定（见 2.5 表）；生成后 `Bb.A(slots, list, legacy, bootChanges)` 强制“Root 写入分区与本次原系统签名分路不符。”。

---

# 3 `fh_loader.exe` / `QSaharaServer.exe` 调用规范

## 3.1 公共执行器（`Cd.A`，`C/Cd.cs:124-201`）

所有外部工具都通过同一执行器启动：

- `ProcessStartInfo(exePath, args)`：`WorkingDirectory = 指定目录`、`UseShellExecute=false`、`CreateNoWindow=true`、重定向 stdout+stderr；**不设置编码**（沿用 .NET 默认控制台编码，中文 Windows 期望 GBK/936；C++ 侧建议按 OEM CP936 解码，宽字符路径用 `CreateProcessW`）。
- stdout/stderr 逐行回调：先原样写入日志（`log`），再用正则抓进度：
  `(?:PercentComplete|percentage|percent).*?([0-9]{1,3})(?:\.[0-9]+)?`（IgnoreCase），命中值 clamp 到 `[0,99]` 作为进度；带进度且非回读时退出后补 100。
- 超时单位为**秒**：`process.WaitForExit(timeout*1000)`；超时即 `Kill()` 并抛异常：“工具等待超时，已停止流程。刷写若已开始，保持 9008 连接，不要直接重启。”（重试无意义，须保持连接）。
- 进程退出后调用 `at.A(exe, exitCode, combinedOutput, readBackFlag)` 做输出判定（3.5）；`adb.exe devices`/`fastboot devices` 的输出额外经 `aK.A` 归一化。
- 所有异常类型为自定义 `as`（`A/aT.cs:98-113`）：字段 `Executable`（仅文件名）、`ExitCode`、`Output`（完整输出）；消息 = “<exe> 执行失败或未返回完整成功标记（退出码 N），后续写入和重启已停止；请保留连接并查看日志。”

## 3.2 `fh_loader.exe` 命令行模板

统一公共前缀（`--port=\\.\COMx` 中的反斜杠在 C# 字符串里是双写，实际参数为 `--port=\\.\COM7`）：

| 场景 | 可执行文件（`<Base>` 相对） | 参数模板 | cwd | 说明 |
|---|---|---|---|---|
| 四代整包/四代 Root | `bin\fh_loader.exe`（561,152 B） | `--port=\\.\<COMx> --memoryname=ufs --zlpawarehost=1 --noprompt --showpercentagecomplete --search_path=<Stage> <附加参数>` | `<Stage>` | `A/C.cs:514-524`、`A/aX.cs:342-346`；`<附加参数>` 见 3.2.1 |
| 四代动态 Root（`Bj.A` 通用） | `bin\fh_loader.exe` | 同上 | `<Stage>` | `B/BJ.cs:789-796`（默认超时 1800 s） |
| 五代 Root（写入/回读） | `bin\gen5-root\tools\fh_loader.exe`（481,280 B） | 同上 | `<Stage>` | `B/BJ.cs:1024-1043`；带 `Bl` 上下文时走 `BM.A` 附加诊断校验（3.7） |
| 无极 Root（写入/回读） | `bin\wuji-root\tools\fh_loader.exe`（481,280 B） | 同上 | `<Stage>` | `B/BJ.cs:1267-1273` |
| 五代连接探测 | `bin\gen5-root\tools\fh_loader.exe` | `--port=\\.\<COMx> --memoryname=ufs --zlpawarehost=1 --noprompt --noreset --skipstorageinit --search_path=<Stage> --sendxml=gen5_connection_probe.xml` | `<Stage>` | `B/BL.cs:104-110`，**25 s**；`at.A("fh_loader.exe",0,out)` 要求 `{All Finished Successfully}` |
| 无极连接探测 | `bin\wuji-root\tools\fh_loader.exe` | 同上，`--sendxml=wuji_connection_probe.xml` | `<Stage>` | `B/BM.cs:556-564`，25 s |
| 四代连接探测 | `bin\fh_loader.exe` | 同上，`--sendxml=connection_probe.xml` | `<Stage>` | `A/aS.cs:72-78`，25 s |
| 设置活动槽 | 同上对应代 | `--setactivepartition=1`（A 槽）/`--setactivepartition=2`（B 槽） | `<Stage>` | `B/BP.cs:360/405`，120 s |
| 读容量 | 四代 `bin\fh_loader.exe` | `--getstorageinfo=0` | `<Stage>` | 120 s |
| 重启 | 同上对应代 | `--reset` | `<Stage>` | `A/aV.cs:420`，120 s；发出前 misc 启动标记已写并回读 |

### 3.2.1 `<附加参数>`（XML 与超时）

| 用途 | 参数 | 默认超时(s) |
|---|---|---:|
| 整包写入 | `--sendxml=program.xml` | 7200 |
| 整包 GPT patch | `--sendxml=patch.xml` | 600 |
| 整包完整回读 | `--sendxml=full_verify.xml --convertprogram2read` | 7200 |
| 整包启动链回读 | `--sendxml=verify.xml --convertprogram2read` | 1800 |
| 整包刷前 GPT 读取 | `--sendxml=gpt_before.xml --convertprogram2read` | 360 |
| 整包刷后 GPT 读取 | `--sendxml=gpt_after.xml --convertprogram2read` | 360 |
| 四代 Root GPT 读取 | `--sendxml=root_gpt.xml --convertprogram2read` | 600（`aX`）/1800（`Bj`/`BL`/`Bm`） |
| 四代 Root 启动链兼容回读 | `--sendxml=root_compat.xml --convertprogram2read`（`.358` B 槽为 `root_compat_b.xml`） | 1800 |
| 四代 Root 写入 | `--sendxml=root_program.xml` | 900（旧 .259 流程）/1800（通用） |
| 四代 Root 回读 | `--sendxml=root_verify.xml --convertprogram2read` | 900 / 1800 |
| 四代动态 Root GPT | `--sendxml=dynamic-gpt.xml --convertprogram2read` | 1800 |
| 四代动态 源分区回读 | `--sendxml=dynamic-source-<slot>.xml --convertprogram2read` | 1800 |
| 四代动态 OS4 pvmfw 回读 | `--sendxml=dynamic-os4-source-<slot>.xml --convertprogram2read` | 1800 |
| 四代动态 A/B 系统签名回读 | `--sendxml=dynamic-systems.xml --convertprogram2read` | 1800 |
| 四代动态写入 | `--sendxml=dynamic-program.xml` | 1800 |
| 四代动态回读 | `--sendxml=dynamic-verify.xml --convertprogram2read` | 1800 |
| 五代 GPT 读取 | `--sendxml=gen5_gpt.xml --convertprogram2read` | 1800 |
| 五代 预备回读 | `--sendxml=gen5_preliminary.xml --convertprogram2read` | 1800 |
| 五代 刷后 GPT 复核 | `--sendxml=gen5_fresh_gpt.xml --convertprogram2read` | 1800 |
| 五代 单分区写入 | `--sendxml=gen5_efisp_program.xml` / `gen5_init_boot_program.xml` / `gen5_init_boot_b_program.xml` | 1800 |
| 五代 单分区回读 | `--sendxml=<tag>_verify.xml --convertprogram2read` | 1800 |
| 无极 GPT 读取 | `--sendxml=wuji_gpt.xml --convertprogram2read` | 1800 |
| 无极 预备回读 | `--sendxml=wuji_preliminary.xml --convertprogram2read` | 1800 |
| 无极 刷后 GPT 复核 | `--sendxml=wuji_fresh_gpt.xml --convertprogram2read` | 1800 |
| 无极 单分区写入 | `--sendxml=wuji_abl_program.xml` / `wuji_abl_b_program.xml` / `wuji_efisp_program.xml` / `wuji_init_boot_program.xml` / `wuji_init_boot_b_program.xml` | 1800 |
| 无极 单分区回读 | `--sendxml=<tag>_verify.xml --convertprogram2read` | 1800 |
| 切槽 GPT 读/写/回读 | `--sendxml=root_slot_read.xml --convertprogram2read` / `--sendxml=root_slot_current.xml --convertprogram2read` / `--sendxml=root_slot_fresh.xml --convertprogram2read` / `--sendxml=root_slot_{backup,primary}_write.xml` / `--sendxml=root_slot_{backup,primary}_verify.xml --convertprogram2read` | 120 |
| misc 启动标记读/写/回读 | `--sendxml=recovery_misc_read.xml --convertprogram2read` / `--sendxml=recovery_misc_write.xml` / `--sendxml=recovery_misc_verify.xml --convertprogram2read` | 120 |

> 四代旧 `.259` 流程在写 `root_program.xml` 时只用 900 s 且先做 `BP.A(array2)` 检查（两分区）；通用流程 1800 s。

## 3.3 `QSaharaServer.exe` 命令行模板

| 场景 | 可执行文件 | 参数 | cwd | 超时 | 成功判据 |
|---|---|---|---|---|---|
| 四代 loader 上传 | `bin\QSaharaServer.exe`（176,128 B） | `-p \\.\<COMx> -s 13:loader.melf -t 30` | `<Stage>` | 120 s | 仅退出码 0 + 无错误关键字（`at.A` 通用校验）；失败后 `aT` 可重同步一次 |
| 四代 loader 重同步 | 同上 | 同上 + ` -k -i` | `<Stage>` | 120 s | 同上 |
| 五代多镜像（高版本） | `bin\gen5-root\tools\QSaharaServer.exe`（214,016 B） | `-p \\.\<COMx> <8 个 -s id:path> -t 30`（首次）或 `… -t 30 -k -i`（重同步） | `<Stage>\loader_2.0.11.043` | 120 s | 输出**必须包含** `Successfully uploaded all images`，否则“未返回全部引导镜像完成标记。” |
| 五代多镜像（低版本） | 同上 | 同上 | `<Stage>\loader_2.0.02.083` | 120 s | 同上 |
| 无极多镜像 | `bin\wuji-root\tools\QSaharaServer.exe` | 同上（8 个 `-s`） | `<Stage>\wuji_loader` | 120 s | 输出必须包含 `Successfully uploaded all images`，否则“多镜像完成标记缺失。” |

五代/无极的 8 个 `-s` 由 `qsahara_device_programmer.xml` 生成（`BL.A(version, folder)` / `Bm.a(folder)`），格式 `-s <image_id>:<绝对路径>`、以空格连接：

- image_id 顺序固定：`36, 37, 21, 60, 59, 61, 13, 38`；
- 五代对应文件固定：`multi_image_qti.mbn, multi_image.mbn, xbl_sc.elf, signed_firmware_soc_view.elf, sequencer_ram.elf, tme_config.elf, prog_firehose_ddr.elf, xbl_config_devprg.elf`（五代校验：恰好 8 条、image_id 序列等于上表、每个 `image_path` 必须是纯文件名；无极额外校验完整文件顺序与 `chipset=="kaanapali"`，否则“五代多镜像引导清单不符。”/“无极多镜像引导清单不符。”）；
- 五代：把 `bin\gen5-root\<version>\` 下全部文件复制到 `<Stage>\loader_<version>\` 后再发（`B/BL.cs:317-336`）；`2.0.11.043` 先试，失败/未建立会话再试 `2.0.02.083`；
- 无极：只复制 `bin\wuji-root` 根目录扩展名为 `.xml/.elf/.mbn` 的文件到 `<Stage>\wuji_loader\`（不含 `.ko/.img/efisp/abl`），再发。

## 3.4 超时总表

| 操作 | 超时 |
|---|---|
| 上述 3.2.1 / 3.3 表内值 | 见表 |
| 连接探测 fh_loader | 25 s |
| GPT 读取（四代 Root） | 600/1800 s |
| `--getstorageinfo=0` | 120 s |
| `kptools.exe`（`-u` / `-p`） | 120 s |
| `adb devices` / `getprop` / `uname -r` / `getconf PAGE_SIZE` | 2–3 s |
| `adb install -r` | 180 s |
| `adb uninstall` / `dumpsys package` 版本核对 / `monkey` 启动 | 60 s |
| `adb devices -l`（识别用）/ `getprop`（识别用） | 2 s / 3 s |
| `adb shell command -v su` | 20 s |
| `adb shell su -c 'id'` | 45 s |
| `adb reboot edl` / `su -c 'reboot edl'` | 30 s |
| 自动识别总预算 | 15,000 ms（合法范围 1000–25000 ms），临近超时抛 `TimeoutException("自动识别超时，请保持手动选择并重新连接后重试。")` |

## 3.5 输出解析规则（`at`，`A/aT.cs:142-306`）

时间戳前缀：`^[ \t]*(?:\d{2}:\d{2}:\d{2}:?[ \t]+)*`（fh_loader 每行可能带 `HH:MM:SS:`）。

基础校验 `at.A(exe, exitCode, output, skipValidation=false)`：

1. `exitCode != 0` → 失败；
2. 任意一行匹配错误正则 `\bERROR\b|value\s*=\s*["']NAK["']|Download Fail`（IgnoreCase）→ 失败；唯一例外是**精确已知诊断**行
   `^[ \t]*(?:\d{2}:\d{2}:\d{2}:?[ \t]+)*INFO: TARGET SAID: 'ERROR: Trying to free an already freed buffer 0'\s*$`
   （按行精确匹配，不能是别的错误文本）；
3. 若 exe 为 `fh_loader.exe` 且不跳过校验：输出中必须**至少出现 1 行**匹配
   `^[ \t]*(?:\d{2}:\d{2}:\d{2}:?[ \t]+)*(?:INFO:\s*)?\{All Finished Successfully\}\s*$`（`Regex.IsMatch` + Multiline），否则失败；
4. 第 4 个参数实际是“跳过校验”开关（`Cd.A(..., bool skipValidation)`），用于 `adb.exe` 等纯查询命令（adb 输出可能含无关文本）；`fh_loader`/`QSaharaServer` 的写入/回读调用一律不跳过。

> 基础校验只要求成功标记“存在”；要求成功标记**唯一**且位于最后一条 SUCCESS 之后的是 3.5.1 的写入附加校验与已知诊断路径。

已知诊断的**写入**附加校验（`at.A(output, stage, xmlPath, readBack, log, portTraceBefore)`，仅当 exe 参数匹配 `--sendxml=program.xml` 且不含 `--convertprogram2read`）：

- `port_trace.txt` 与 `program.xml` 必须存在、非重解析点；`port_trace.txt` ≤ 64 MiB、`program.xml` ≤ 4 MiB；
- `port_trace.txt` 的 `CreationTimeUtc.Ticks:LastWriteTimeUtc.Ticks:Length` 指纹必须与刷前记录不同，否则“写入工具未更新本次传输记录，拒绝使用旧记录…”；
- 逐条校验见 3.5.1。

### 3.5.1 逐条 ACK/SUCCESS 口径（`at.A(output, stage, programs)`）

过滤 DEBUG 行与已知诊断后，要求：

1. 恰好 1 个完整结束标记 `{All Finished Successfully}`；
2. 写入文件标记行 `^[ \t]*(?:\d{2}:\d{2}:\d{2}:?[ \t]+)*(?:INFO:\s*)?\{<program> FILE: '([^'\r\n]+)'\}\s*$` 的数量 **等于** XML 中 `<program>` 条目数，且每一行路径（`Path.GetFullPath`）与 XML `filename` 相对 `<Stage>` 的绝对路径逐条一致（顺序敏感）；
3. 两个标记之间（本条文件标记 → 下一条/结尾）必须**各有且仅有 1 个**：
   - `^\s*<response value="ACK" rawmode="true"\s*/>(?:</data>)?\s*$`
   - `^\s*<response value="ACK" rawmode="false"\s*/>(?:</data>)?\s*$`
   - `^[ \t]*(?:\d{2}:\d{2}:\d{2}:?[ \t]+)*(?:INFO:\s*)?=*\s*\{SUCCESS\}\s*=*\s*$`
   且顺序必须为 `ACK(rawmode=true) < ACK(rawmode=false) < SUCCESS`；
4. 全输出中 `{SUCCESS}` 行数 == 条目数；
5. 完整结束标记必须位于最后一条 SUCCESS 之后（否则“完整结束标记早于本次最后一条写入确认，记录尾部不完整…”）。

任一不满足 → “本次写入缺少完整且有序的逐条 ACK / SUCCESS：<label>” / “本次写入文件或顺序与当前 XML 不符…” / “本次写入没有唯一完整结束标记…”（并停止后续写入/重启）。

> `QSaharaServer.exe` 只走基础校验（退出码+错误关键字），成功标记由调用方用 `IndexOf("Successfully uploaded all images")` 判定。

## 3.6 重试与降档

### 3.6.1 Sahara/Firehose 握手重同步（`aT`，`A/aT.cs:16-141`）

只在两类可识别失败上允许**一次**重同步：

- `QSaharaServer.exe`：非 0 退出且输出匹配 `Unable to read packet header\.\s*Only read 0 bytes\.`（IgnoreCase），且输出**不**包含任何 `SAHARA_NAK|\bNAK\b|authenticat|signature|hash verification|Successfully uploaded|protocol completed|bytes transferred|start_image_transfer|Sending image|ReadData|READ_DATA|image_id|Image ID received`；
- `fh_loader.exe`：非 0 退出且输出匹配 `target is in SAHARA mode|target is speaking SAHARA`，且不含 `value\s*=\s*["']NAK["']|authenticat|signature|hash verification`。

重同步流程：校验设备身份/端口/USB 位置未变（`aq.A(probe())==port`、`InstanceId`、`Location` 归一化比较，否则“9008目标设备、USB位置或端口变化，已停止握手恢复…”）→ 写 `edl_handshake.json`（schema 见 5.2）→ 重新发送 Sahara（带 `-k -i`）→ 再执行 Firehose 探测 → 成功写 `state="firehose_confirmed"`，失败写 `firehose_not_confirmed`。全程 `attempted` 只允许一次。`edl_handshake.json` 异常写盘只记日志，不失败。

### 3.6.2 五代双版本引导降档（`B/BL.cs:307-382`）

按 `2.0.11.043`（高）→ `2.0.02.083`（低）顺序：

1. 每个版本：复制版本目录到 `<Stage>\loader_<version>` → `QSaharaServer` 发送（失败不中断，记录 ex）→ 取 9008 端口 → 写 `gen5_connection_probe.xml` → `fh_loader` 探测（25 s）→ 成功后返回该版本号（五代流程记录 `loader_version`，写入校验只对 `2.0.11.043` 启用附加诊断容忍）；
2. 探测失败调 `aT` 重同步一次（内部再发一次带 `-k -i` 的 Sahara + 再探测）；
3. 仍失败 → 高版本提示“高版本引导未建立可用会话；核对同一端口后尝试低版本。”，低版本再走一遍；
4. 两套都失败 → “五代引导均未确认，未开始任何分区写入：<version>：<err>；<version> 探测：<err>”。

无极只有一套引导：Sahara 失败只记录“无极 Sahara 未确认，检查现有 Firehose 会话：…”，然后直接探测；探测失败走一次 aT 重同步；最终失败“无极引导握手未建立，尚未写入分区；此错误不等于端口被占用。”。

## 3.7 五代写入的附加诊断容忍（`BM.A`，`B/BM.cs:102-175`）

**仅**当同时满足以下条件时才允许忽略两种额外报错：

- 退出码 `0`；
- 可执行文件绝对路径 == `BL.A("tools/fh_loader.exe")`（五代 tools 版本）；
- `Bl.Loader == "2.0.11.043"`；
- 输出中恰好各出现一次、且顺序为：
  1. `ERROR: invalid gpt entry number 128 entry size 128`
  2. `ERROR: fail to get custom partitiont`
  允许 `<log value="…" />` XML 形式与 `INFO: TARGET SAID: '…'` 日志形式两种载体；
- 过滤这两行后不得再含 `\bERROR\b`（DEBUG 前缀行除外）；
- 本次 tag/目标必须是单条写入：`gen5_efisp`→`efisp`、`gen5_init_boot`→`init_boot_a`、`gen5_init_boot_b`→`init_boot_b`，且 `--sendxml=<tag>_program.xml`、不含 `--convertprogram2read`、目标 count>0；
- 重新校验 `BL.A()`（23 项资源）、本次新生成的 `port_trace.txt`（≤64 MiB 且时间戳/长度指纹变化）、`<tag>_program.xml`（≤64 KiB）、镜像长度 == `count*4096` 且 SHA256 等于本次生成时记录值；
- 程序 XML 根为 `<data>` 且仅 1 个 `<program>`，8 个属性全部匹配（filename/label/SECTOR_SIZE_IN_BYTES=4096/file_sector_offset=0/sparse=false/start_sector/num_partition_sectors/physical_partition_number）；
- 对该单条 program 再做一次 3.5.1 的 ACK/SUCCESS 有序校验；
- 写出 `<tag>_program_check.json`（schema 见 5.2），然后**必须先完成完整回读 SHA256** 才允许下一条写入或重启。

任一条不满足 → “五代附加提示不是本次已确认的精确附加探测组合，已停止后续写入。”/“五代附加探测兼容条件不满足，已停止；不会忽略退出码或其他引导错误。”/“五代传输含其他错误，未允许继续。”等。

## 3.8 写入 XML / 回读 XML 模板与校验口径

### 3.8.1 生成方式（`A/B.cs:226-234`）

- 写文件：`new XDocument(new XDeclaration("1.0","UTF-8",null), new XElement("data", elements)).Save(path)`（带 BOM 的 UTF-8 由 .NET 决定；C++ 侧建议无 BOM 或与之一致不影响解析）。
- 单个 program 元素属性**顺序固定**（`A.b.A(A.B, filename)`）：

```xml
<program SECTOR_SIZE_IN_BYTES="4096" file_sector_offset="0" filename="…" label="…"
         num_partition_sectors="…" physical_partition_number="…" start_sector="…" sparse="false" />
```

- `filename` 为 `<Stage>` 内相对文件名（不含路径），fh_loader 从 `--search_path=<Stage>` 解析。
- GPT 读回模板：LUN 0..5 各一条

```xml
<program SECTOR_SIZE_IN_BYTES="4096" file_sector_offset="0" filename="<prefix>_<lun>.bin"
         label="gpt<lun>" num_partition_sectors="6" physical_partition_number="<lun>"
         start_sector="0" sparse="false" />
```

- 探测模板：`<data><nop value="ping" /></data>`（文件名 `connection_probe.xml` / `gen5_connection_probe.xml` / `wuji_connection_probe.xml`）。
- 回读模板：与写入相同属性，`filename` 换成回读文件名，调用参数加 `--convertprogram2read`。
- 四代整包 patch XML：从 ROM 的 `patch0..5.xml` 中取 `<patch filename="DISK">` 节点，重写为 `<data>` 根（不足则“缺少 DISK GPT patch”）。

### 3.8.2 回读校验口径

| 校验对象 | 规则 |
|---|---|
| 单条回读文件 | 文件长度必须等于 `<program>.num_partition_sectors * 4096`（越短即“回读不完整”/“回读长度不符”），SHA256 必须等于写入前记录的源镜像 SHA256（四代写前记录 `readbackSpecs`，五代/无极写前记录 `dynamic/wuji/gen5 … -build.json` 内的 hash） |
| 四代整包完整回读 | 逐条非 GPT program：长度 == sectors*4096，`A.b.A(回读文件, spec)` 按源文件长度截断后 SHA256 比对；“刷后 SHA256 回读校验失败：<name>。停止重启，请保留 9008 连接。” |
| 四代整包启动链回读 | 只回读 `^(boot\|abl\|init_boot\|vbmeta\|vendor_boot\|vbmeta_system\|recovery)_[ab]$`，长度==sectors*4096 + SHA256 比对 |
| 刷后 GPT 复核 | 重新读 6 LUN 的 `gpt_after`/`gen5_fresh_gpt`/`wuji_fresh_gpt`/`root_slot_fresh`，与刷前快照逐字节比较；misc 条目的 LUN/start/count 必须与清单/布局完全一致，否则“刷后 misc 布局与固定原包不同，未写入 Recovery 启动标记或重启。” |
| efisp 回读 | 单条回读 SHA256 == 生成镜像 hash（64 位）；五代/无极写 efisp 前还会二次读取 GPT 并与初始快照逐字节比较（“写入前五代/无极 GPT 已变化，未刷写 efisp。”） |
| 切槽 GPT 回读 | 主/备 GPT 各写一次再回读，逐字节等于 `NextPrimary/NextBackup`；不一致“切换目标槽位的 GPT 回读失败，停止 Root 写入和启动。”；`--setactivepartition` 后还要求 `slot_current` 与初始 `root_gpt` 逐字节一致 |
| misc 启动标记 | 读 misc 首 4096 B → 修改（Recovery: offset0 `"boot-recovery"`、offset64 `"recovery\n"`；Android: 清 0..32 与 64..832）→ 写 1 sector → 回读逐字节相等，否则“Recovery 启动标记回读不一致，保持当前状态，未发送重启命令。” |

## 3.9 启动/重启控制

- 进入 9008：若 `probe()` 已有 1 台 → 直接复用；>1 台报“检测到多台 9008 设备。请核对目标设备。”；0 台时要求 ADB 恰好 1 台且 `device`，可选走 `su`：先 `command -v su`（20 s，输出必须为 `/…/su` 形如 `(?m)^/[^\r\n]*\bsu\s*$`），再 `su -c 'id'`（45 s，必须含 `uid=0`，否则“未获得 Shell 的 root 权限，未发送重启命令。请在 KSU / SukiSU 的超级用户列表允许 Shell（UID 2000）…”），然后 `shell su -c 'reboot edl'`；非 root 路径直接 `reboot edl`（30 s，命令异常只记日志继续等 COM）。
- 退出 9008/重启：写 misc 启动标记并回读通过后 `--reset`（120 s）。
- 端口/设备一致性：每次发送前 `aq.A(probe())` 必须返回同一 `COMx`（格式 `\ACOM[1-9][0-9]*\z`），且 `aT` 还会比较 USB `InstanceId/Location`；不一致即停（“9008 端口变化/目标设备或端口改变”系列错误）。

---

# 4 设备识别、版本读取与布局校验

## 4.1 ADB 事实采集（`BT`，`B/BT.cs:15-274`；`aL`，`A/aL.cs`）

总预算 15 s（`BT.a` 传 15000；合法 1000–25000 ms），所有子命令按“剩余预算”动态缩短超时；预算耗尽抛 `TimeoutException`。

| 步骤 | 命令（`<Base>\bin\adb.exe` 执行，cwd=`<Base>`） | 超时 | 解析 |
|---|---|---:|---|
| 设备列表 | `devices -l` | 2 s | 单行匹配 `^([^\s]+)\s+(device\|unauthorized\|offline\|recovery\|sideload\|bootloader\|connecting\|no permissions)\b[^\r\n]*\r?$`；必须恰好 1 台且状态 `device`；序列号正则 `\A[a-zA-Z0-9_.:\-]+\z` |
| 系统属性 | `-s <serial> shell getprop` | 3 s | 输出 ≤524,288 B；按 `[key]: [value]` 解析（`A.Properties` 用全量键值，`aL` 只用 17 个白名单键）；重复键内容冲突 → “系统属性重复且内容冲突，请重新连接后识别。” |
| 内核版本 | `-s <serial> shell uname -r` | 2 s | 去空白 → `KernelRelease` |
| 页大小（仅五代/无极身份） | `-s <serial> shell getconf PAGE_SIZE` | 2 s | 存入 `Properties["coldtool.kernel.page_size"]`，必须 `"4096"` |
| 管理器包列表 | `-s <serial> shell pm list packages` | 2 s（允许无输出） | 逐行 `^package:([a-zA-Z0-9_.]+)\s*$`，与已知 4 包名求交 → `ManagerPackages`；不可读时 `PackageHintsAvailable=false` + 诊断“管理器应用列表不可读取；不据此判断 Root。” |
| 管理器版本 | `-s <serial> shell dumpsys package <pkg>`（每个包一次；剩余预算 <4 s 跳过） | 1 s | `\bversionCode=(\d+)\b`、`(?m)^\s*versionName=([^\r\n]+)` → `Managers[]` |
| KSU 模块探测 | `-s <serial> shell "<script>"`（`if [ -r /sys/module ] && [ -x /sys/module ]; then … echo Y700_KSU_MODULE_PRESENT / NOT_VISIBLE / UNKNOWN; fi`） | 2 s | 仅 PRESENT/NOT_VISIBLE 映射到 `KernelSuModulePresent` |
| 启动复核 | `-s <serial> shell getprop sys.boot_completed` | 2 s | 必须 `1`；识别期间变化 → “系统启动状态在识别期间改变，请重新识别。” |

识别前置失败：未检测到 ADB 设备 / 多台 / unauthorized / 非 device / recovery|sideload 均中止（“Android 系统尚未完成启动，请进入系统后重新识别。”等）。整包/管理器安装等待循环为 10 分钟（每 2.5 s 轮询）。

## 4.2 机型判定（优先级从高到低）

1. **SKU/机型属性前缀匹配**（`BE.A(BT)`，`B/BE.cs:103-128`）：依次检查 `ro.boot.product.hardware.sku`、`ro.boot.hardware.sku`、`ro.product.vendor.model`、`ro.product.odm.model`，正则 `(?<![A-Z0-9])<Prefix>(?:[A-Z]{1,3})?(?![A-Z0-9])`（IgnoreCase）唯一命中机型注册表：
   `y700_1/TB9707`、`y700_2/TB320`、`y700_3/TB321`、`y700_4/TB322`、`y700_5/TB323`、`y700_5g/TB324`。
2. **身份对象 `aL` 的 Reported**（`BE.A(aL)`）：`Supported==true && !OtherLenovoModel` → `y700_4`；否则按 `Reported` 前缀唯一匹配。
3. 都不命中 → `null`，抛“未识别受支持的 Y700 机型，请重新选择；自动免解仅提供 Y700 机型。”

`aL.A(getprop文本)` 判定细节（`A/aL.cs:140-225`）：

- 先看 SKU 两键 + `ro.product.*_for_attestation` 三键（`RetainedModelKeys`）；若其中出现机型模式，则 `Reported` 取该值并只在这些键里找；否则回退到其余产品键；
- 机型模式 `(?<![A-Z0-9])TB(?:[0-9]{3}|9707)[A-Z]{1,3}(?![A-Z0-9])`；
- 命中 `TB322FC` → `Supported=true`（四代原生）；出现任何非 `TB322FC` 的 TB 型号 → `OtherLenovoModel=true`（随后 `aL.A()` 抛“检测到不兼容机型 <x>，已停止进入9008及刷写。”）；
- 纯文本输入恰为 `TB322FC`（transport 传参场景）也视为 `Supported`，`Source="transport"`；
- `HyperOsHint`：`ro.mi.os.version.name` / `ro.miui.ui.version.name` 任一非空；
- `Mode`=`ro.bootmode`，`BootCompleted`=`sys.boot_completed`；
- 四代 OS4 移植例外（`BE.A(aL, "y700_4")`）：在 `!OtherLenovoModel && HyperOsHint && BootCompleted=="1" && Mode 非 recovery/sideload` 时允许手动选四代。

控件/流程闸门：五代要求 identity `Reported=="TB323FU"`（`BL.A(aL)`）；无极要求 `Reported=="TB324ZC"`（`Bm.A(aL)`），且五代/无极都要在所有 7 个机型键上交叉确认没有其它 TB 型号（否则“实际机型未确认为 Y700 五代 TB323FU，不能使用五代 efisp 和引导。”/“实际机型未确认为 TB324ZC，不能使用无极专用 ABL、EFI 和引导。”）。

## 4.3 系统/版本识别（`Bu.A`，`B/BU.cs:351-434`）

判定顺序：

1. `Bm.A(identity)` → `SystemId="wuji_dynamic"`，`SystemName = ro.build.display.id || ro.build.fingerprint`，Summary “已识别 Y700 无极 TB324ZC，请选择上方一键免解 Root。”；
2. `BL.A(identity)` → `SystemId="gen5_dynamic"`，Summary “已识别 Y700 五代；请选择上方一键免解 Root。下方预制分路保留手动选择，不自动套用。”；
3. `ro.build.fingerprint` 匹配 `(?:^|[/_\s])ZUXOS[_-](\d+\.\d+\.\d+\.\d+)(?=[_/:\s]|$)`（IgnoreCase）：
   - 命中多个版本 → “系统指纹包含多个 ZUXOS 版本，保留手动选择。”；
   - 命中一个 → `SystemId="official_<ver>"`、`FirmwareVersion=<ver>`、`SystemName="ZUXOS <ver>"`；再用 `ro.build.display.id + ro.build.version.incremental` 的 `(?<![\d.])\d{1,4}\.\d{1,4}\.\d{1,4}\.\d{1,4}(?![\d.])` 交叉校验，冲突或 `ColorOS/小米`属性冲突（`B(P_0)`）→ “系统属性存在版本或系统类型冲突，保留手动选择。”；
   - 内核匹配（见 2.5）不通过 → “系统版本已识别；内核与已验证标识不一致，保留手动选择。”；无资源 → “已识别系统版本，但暂无配套 Root 资源，保留手动选择。”；
4. `Fingerprint+BuildDisplay` 匹配 `Color[ _-]?OS` 或 `ro.build.version.opporom` 非空 → `SystemId="coloros6"`，SystemName “ColorOS（具体移植包待确认）”，推荐仅 `original/ksu330/suki420`，Summary “识别到 ColorOS 线索，无法据此确认第六版 by@百年hons；请手动核对分路。”；
5. 其余 → Summary “没有可确认的系统版本标识，不按内核或管理器猜测分路；保留手动选择。”。

槽位显示：`ro.boot.slot_suffix` == `_a` → `CurrentSlot="A"`，`_b` → `"B"`，否则 `"未识别"`。

内核标识常量：`Stock259Kernel="6.6.118-android15-8-g350f378eb496-ab14943902-4k"`、`Suki259GkiKernel="6.6.102-android15-8zakozako"`（`B/BU.cs:171-173`）。

## 4.4 GPT / 布局校验

### 4.4.1 读取方式

四代/五代/无极统一：`<prefix>_gpt.xml` 读 LUN 0–5 的扇区 0..5（每条 `start_sector=0, num_partition_sectors=6`，共 24,576 B/LUN），fh_loader `--convertprogram2read`；随后用 `A.b.A(byte[], lun)` 解析（每 LUN 一份）。`.358`/`.259` 等四代分路读取后与 `system.layout`（112 分区）比较。

### 4.4.2 GPT 解析器规则（`A.b.A(byte[], int)`，`A/B.cs:144-208`）

- 数据长度 ≥ 24,576；偏移 4096 起 8 字节必须为 `EFI PART`；
- Header：`header_size`（+12）∈[92,4096]；`num_entries`（+80）∈[1,128]；`entry_size`（+84）必须 `128`；`partition_entry_lba`（+72）必须为 `2`（即入口数组固定从 LBA2/字节 8192 开始，代码不读取该字段计算偏移）；
- CRC：头 CRC（+16，计算时清零 +16..+19）与入口数组 CRC（+88，数组 = 偏移 8192 起 `num_entries*128` 字节）；
- 入口：type GUID 16 B 全 0 视为空条目；名字 = UTF-16LE 偏移 +56 长度 72（尾部 `\0` 去除）；`first_lba`=+32、`last_lba`=+40、`attributes`=+48；
- `first_lba >= 6`，且 `last >= first`；唯一例外（`a()` 变体，canonical=1）：LUN0、名字 `userdata`、`first>=6` 且 `last == first-1` → `Count=0`；
- 分区名重复 → “GPT 出现重复分区名。”。
- 错误：“LUN <n> GPT 签名无效。”/“GPT 格式不受支持，停止刷写。”/“GPT CRC 校验失败。”/“LUN <n> GPT 分区范围无效：<name> [start, last]。”

`A.B` 结构：`Name/Lun/Start/Count/Attributes`，`Key = "<Lun>:<Name>"`。

### 4.4.3 `root_layout.bin`（四代固定 LUN0 锚点，24,576 B）

已解码验证：偏移 4096 的 GPT 头合法（header_size=92、revision=0x10000、32 个入口、entry_size=128、头 CRC=`f5e4cd5d`、入口 CRC=`610eebea`、my_lba=1、alternate=5972396、first_usable=6、last_usable=5972391、入口数组 LBA=2），含 16 个分区：

| 分区 | Start(LBA) | Count | Attributes |
|---|---:|---:|---|
| proinfo | 6 | 768 | 0 |
| lenovolock | 774 | 128 | 0 |
| lenovocust | 902 | 76800 | 0 |
| lenovoraw | 77702 | 4096 | 0 |
| ssd | 81798 | 2 | 0 |
| persist | 81800 | 8192 | 0 |
| misc | 89992 | 256 | 0 |
| keystore | 90248 | 128 | 0 |
| frp | 90376 | 128 | 0 |
| super | 90504 | 5767168 | 0 |
| vbmeta_system_a | 5857672 | 16 | 0x1004000000000000 |
| vbmeta_system_b | 5857688 | 16 | 0x1000000000000000 |
| metadata | 5857704 | 16384 | 0 |
| rawdump | 5874088 | 65536 | 0 |
| pstoredump | 5939624 | 32768 | 0 |
| userdata | 5972392 | 0（last=start-1 的占位） | 0 |

用途（`aw.a()`，`A/aW.cs:157-163`；调用点 `A/aX.cs:457-473`、`B/BA.cs:815-828`）：

- `aX` 旧 `.259` 流程把它作为 `metadata`/`userdata` 的期望锚点：实机 `metadata` 必须 LUN/Start/Count 完全一致；实机 `userdata` 只要求 LUN/Start 一致（Count 允许增长）；其余锚点（`misc`、`boot_a/b`、`abl_a/b`、`init_boot_a/b`、`vendor_boot_a/b`、`vbmeta_a/b`、`recovery_a/b`）取自 `rom_manifest.json.programs`；
- 四代整包计划构建时与 manifest 锚点合并后做 `aL.A` 校验。
- 它**不是**当前 `.358` 系统的 userdata 布局（`.358` 的 `userdata.count=55,418,451`），只用于“第六版固定原包”锚点。

### 4.4.4 四代各系统布局元数据

| 文件 | 结构 | 条数 | 用途 |
|---|---|---:|---|
| `root_system358.json` | `{id,label,layout:[A.B],compatible:[{partition,allowed:[A.A]}],profile_ids[5]}` | layout 112；compatible 8 | `.358` Root：读取实机 GPT 与 layout 全锚点比较；再对 8 个启动链分区（`boot_a,init_boot_a,vbmeta_a,abl_a,vbmeta_system_a,recovery_a,dtbo_a,vendor_boot_a`）做“现有镜像 ∈ allowed 集合（长度+SHA256）”判定；A 槽不匹配时检查 B 槽同 8 分区；`BA.A(flagA,flagB)` 选槽，都不匹配抛“A、B 槽都不属于 .358 配套启动链，已停止；请先安装完整 .358 系统。” |
| `root_system259.json` | 同上 | layout 112；compatible 10（`vendor_boot/vbmeta_system/recovery/boot/abl` × a/b，`allowed` 含原厂与候选） | `.259` 旧流程：只写 `init_boot_a` + `vbmeta_a` 两条；回读 5 个兼容分区 `boot_a/abl_a/vendor_boot_a/vbmeta_system_a/recovery_a` 与 allowed 集合比对；只能 A 槽；metadata/userdata 锚点取自 `root_layout.bin` |
| `root_hyperos4.json` | 同上 | layout 112；compatible 9 | HyperOS4 v1：9 个启动链分区校验（含 `pvmfw_a`）；ABL 必须保留配套 ABL（现 ABL hash 与候选 ABL 不同则“HyperOS4 v1 必须保留该移植包的配套 ABL；现有 ABL 不匹配，已停止写入。”） |
| `root_stock_systems.json` | `aZ[]`：`{id,label,kernel_release,inputs[3],profile_ids[],hash_checks[],chain_checks[],…}` | 4 套（.229/.117/.063/.358） | 多版本原厂分路：需用户选中**完整解压原包**才能做 GPT/XML/启动链核验（`az`）；缺包抛“<label> 的候选镜像已内置，但缺少对应整包的 GPT / XML 和完整启动链核验。请先在“整包刷机”页选择匹配的完整解压包；不会进入9008或写入。” |

`.358` 的 `profile_ids=[z358_ksu330, z358_suki420, z358_sukigki, z358_apatch, restore_official_1.5.10.358]`；`.259`、`hyperos4v1` 各 5 个；`.229/.117/.063` 各 4 个（无 GKI）。

### 4.4.5 五代 / 无极的布局硬约束

五代（`BL.A(IEnumerable<A.B>)`，`B/BL.cs:243-292`）：

- 跨 LUN 不允许重名（“五代 GPT 存在跨 LUN 重名分区。”）；
- 必需分区各恰好 1 个：`boot_a, boot_b, init_boot_a, init_boot_b, vbmeta_a, vbmeta_b, vbmeta_system_a, vbmeta_system_b, misc, efisp`（“五代必需分区缺失或重复：<name>”）；
- 每个 LUN 按 Start 排序后：`Count>0`、`Start+Count` 不溢出、无重叠（“五代 GPT 范围越界或重叠。”）；
- `efisp`：`Count*4096 >= 819,200` 且 `Count <= 16,384`（“五代 efisp 分区容量不符。”）；
- `misc` 必须位于 **LUN 0**（“五代 misc 布局不支持，未授权写入。”）。

无极（`Bm.A(IEnumerable<A.B>)`，`B/BM.cs:463-526`）：

- 必需分区多 `abl_a, abl_b`，共 12 个（“无极必需分区缺失：<name>”）；
- `abl_a/abl_b` 的 `Count*4096 == 1,048,576`（“无极 ABL 分区大小不匹配。”）；
- `efisp`：`Count*4096 >= 200,704` 且 `<=16,384` 扇区（“无极 efisp 容量不匹配。”）；
- `misc` 必须 LUN 0（“无极 misc 所在 LUN 不支持。”）；
- 生成镜像前还会检查目标分区 `Count*4096` 与生成文件长度一致（“五代/无极生成镜像与所选槽位容量不符。”）。

### 4.4.6 四代动态 Root 的布局校验

`Bj.A`（四代动态）：读取 6 LUN GPT → `aL.A(live, BA.A().layout)`（即 `.358` 的 112 分区 layout 全锚点比较，含 `metadata/userdata` 之外所有锚点；`userdata` 只比 LUN/Start）→ `BP` 判定槽位；随后对所选槽位 8 个分区（`boot, init_boot, vbmeta, vbmeta_system, abl, recovery, dtbo, vendor_boot`，加上 OS4 的 `pvmfw`）做容量上限检查（`Count>0` 且 `Count*4096 <= 268,435,456`，即单分区 ≤256 MiB，否则“实际启动分区容量不支持自动修补：<name>”），再回读镜像并构建。

## 4.5 A/B 槽位判定与切槽

### 4.5.1 当前槽位

1. 优先 ADB：`adb shell getprop ro.boot.slot_suffix` 必须为 `_a`/`_b`，否则“无法识别 Android A/B 槽位，已停止 Root 更新。”（`BP.A(C,serial)`，`B/BP.cs:156-164`）；
2. 与 GPT 交叉验证（`BP.A(stage, gptList, log)`，`B/BP.cs:176-204`）：
   - 取 `boot_a`/`boot_b` 的属性，`active` 位 = `0x4000000000000`（bit 50）；两者相同 → “GPT 中 A/B 活动槽标记不明确，未写入。”；`Current = 有该位 ? "a" : "b"`；
   - 当前槽若同时带 `0x80000000000000`（bit 55，unbootable）→ “当前槽位被标记为不可启动，停止 Root 更新。”；
   - LUN ∉ {1,2} 的所有 `X_a/X_b` 配对分区，其 active 位必须整体一致，否则“GPT 槽位标记不一致：<name>，未写入。”。
3. 流程里还要求 `BP.Current == Ba.Slot`（ADB 槽位），否则“Android 槽位与实际 GPT 路由不一致，停止提取后的修补。”/“五代 ADB 与 GPT 槽位不一致，未写入。”/“无极 ADB 与 GPT 槽位不一致，未写入。”。

### 4.5.2 目标槽选择（`Bp`，`B/BP.cs:514-637`）

- 构造参数只允许 `"a"`/`"b"`/`"ab"`（“请选择 A 槽、B 槽或双槽。”）；
- `Targets`：`"ab"` → `["a","b"]`，否则单槽；`A(current)`：`ab` 时返回当前槽否则返回所选槽；`a(current)`：`ab` 且存在另一槽时 true（需要切槽/同系统校验）；`ToString()` → `A 槽`/`B 槽`/`双槽 A + B`；
- `A(regions, parts…)`：把 `parts × Targets` 排序后与待写分区名集合逐项比较，不一致抛“Root 写入目标与本次所选槽位不一致，未授权写入。”；
- UI 提示 `Notice`：当前==目标 → “当前已为 <X> 槽，保持槽位。\n”；需切槽 → “当前为 <X> 槽：先切换 <Y> 槽并回读槽位表，再刷目标槽。\n另一槽镜像保留；切槽会调整 GPT 槽位标记和类型路由。\n”。

### 4.5.3 切槽写入算法（`B/BP.cs:233-408`）

对满足“LUN∉{1,2} 且存在 `<X>_a` 分区”的 LUN（通常 0/3/4/5）：

1. 读主 GPT（`root_gpt_<lun>.bin`，24,576 B）并校验基础结构（length==24576、my_lba==1、entry_lba==2、num_entries 1..128、entry_size==128、first_usable>=6、last_usable < my? 即 `last_usable < total-4`、所有分区不越过 last_usable）；
2. 读备份 GPT 区域（5 扇区，start=LBA(last-4)，20,480 B）；校验备份头 `my_lba==last`、`alternate_lba==1`、`partition_entry_lba==last-4`、入口数组与主 GPT 完全一致、CRC；
3. 以主 GPT 为底：对每对 `X_a/X_b` **交换分区类型 GUID（16 B）**；设置槽位属性字节（entry 偏移 +54，即 attributes 的 bit48–55）：
   - 目标槽：`|= 0x04`；另一槽：`&= ~0x04`；
   - 若配对是 `boot`：目标槽该字节置 `0x3F`，另一槽该字节 `= (原值 & 0xF8) | 0x02`；
4. 重算主/备 GPT 的入口 CRC（+88）与头 CRC（+16，计算前清零）：主 GPT 入口位于字节 8192、备 GPT 入口位于字节 0（备份区内），入口数取主头 `num_entries`；
5. 写主 GPT：region `{LUN, Start=1, Count=5, "slot_primary_request_<lun>.bin"}`；写备份 GPT：region `{LUN, Start=last-4, Count=5, "slot_backup_request_<lun>.bin"}`；随后各自 `--convertprogram2read` 回读逐字节比对；
6. `--setactivepartition=1`（A 槽）/`2`（B 槽）。

当前槽==目标槽时不做 GPT 改写：重新读 6 LUN `root_slot_current.xml`，与初始 `root_gpt_*` 逐字节比对一致后 `--setactivepartition`。

### 4.5.4 同系统校验

- 切槽前（`ab` 双槽或目标槽≠当前槽）：回读 `vbmeta_system_a/b`（四代动态）或 `boot_a/b + vbmeta_system_a/b`（五代/无极），逐对 SHA256 必须相同，否则“A/B 底层系统不同，所选槽位不属于当前系统；未写入 Root。”/“五代 A/B 启动链或系统不同，所选槽位与当前系统不匹配；未写入 Root。”/“无极 A/B 启动链或系统不同…”；
- `.358` 的 A/B 选择：A 槽 8 分区 ∈ allowed 集合即选 A；否则 B 槽同 8 分区全部匹配才选 B（并在切换后写目标槽）；逻辑见 4.4.4；
- 四代原系统签名（`Bb`）：`vbmeta_system` 内 fingerprint 必须为 `Lenovo/TB322FC` 且版本与所选固件一致（2.6.4）。

## 4.6 UI 展示字段与固定文案

`BU`（`B/BU.cs:13-45`）设备识别结果字段：

| 字段 | 内容 |
|---|---|
| `SystemId` | `wuji_dynamic` / `gen5_dynamic` / `official_<ver>` / `coloros6` / 空 |
| `SystemName` | `ro.build.display.id`（为空回退 `ro.build.fingerprint`），或 `ZUXOS <ver>`、`ColorOS（具体移植包待确认）` |
| `FirmwareVersion` | ZUXOS 版本号（仅 official_*） |
| `Summary` | 见 4.3 各分支固定文案 |
| `CurrentRootSummary` | “检测到 KernelSU 系内核模块；无法区分 KernelSU / SukiSU 或确定驱动版本” / “Root 线索冲突：KernelSU 系模块与 <管理器> 管理器，具体方案未确认” / “当前 Root 驱动未确认；模块不可见不代表未安装（GKI / APatch 等需在管理器确认）” / “Root 方式不确定：检测到 KernelSU 系模块及多个管理器” 等 |
| `ManagerSummary` | “KernelSU 3.3.0（32601）、…”（包名→中文名，附 versionName（versionCode））+ “（仅已安装应用线索）”/“未发现已知管理器应用（不代表没有 Root）”/“管理器应用信息不可读取” |
| `KernelSummary` | “内核：<uname -r>” 或 “内核：未读取” |
| `CanApply` | 是否有可执行推荐 |
| `Recommendations[]` | `Bt{Profile, Reason, Rank, KernelCompatible, ManagerOnlyCompatible}`；排序：Rank 降序 → `version_code` 降序 → `id` 升序 |
| `CurrentSlot` | `A` / `B` / `未识别` |

管理器中文名（`Bu.A(pkg)`）：`me.weishu.kernelsu`→KernelSU；`com.sukisu.ultra`→SukiSU（杂鱼）；`me.bmax.apatch`→APatch；`com.topjohnwu.magisk`→Magisk；未知返回包名或“未知”。

推荐排序权重（`Bu` 内部）：包名基准 KSU=300、SukiSU=200、其他=100；`mode=="GKI"` −200；当前是 GKI 内核（`6.6.102-android15-8zakozako`）且 profile 为 GKI +2000；与当前已装管理器同包名 +600；随后按 version_code 降序、id 升序。`Reason` 固定文案包含“系统版本与内核标识匹配；离线候选，执行时仍核验启动链”、“仅供手动核对第六版；普通 ColorOS 属性无法确认作者和移植包版本”、“需匹配的完整解压刷机包”等。

机型展示（`aL.Display`）：

- `机型：Y700 无极 · TB324ZC`（`Bm.A(identity)`）
- `机型：Y700 五代 · TB323FU`（`BL.A(identity)`）
- `机型：Y700 四代 · TB322FC`（Supported）
- `机型：<Reported> · 待分区核验`（未知但非联想冲突）
- `机型不符：<Reported>`（其它联想机型）

机型资源状态（`Bd.ResourceStatus`，`B/BD.cs:97-115`）：

- `y700_4`：`已内置引导、ABL 与修补工具；执行前核验实际内核及启动签名。`
- `y700_5`：`已内置双版本多镜像引导和 efisp；运行前核验 android16-6.12 / 4 KiB 与实际启动链。`
- `y700_5g`：`已内置无极专用引导、ABL 和 EFI；执行前核验 TB324ZC、内核与启动链。`
- 不可用机型：`缺少本机型已核验的引导、免解 ABL 和内核适配资源，暂不能执行免解 Root。`

流程内机型状态串：整包 `机型：Y700 四代 · TB322FC（分区匹配）`；四代 Root `机型：Y700 四代 · TB322FC（分区匹配）`；五代/无极 Root 完成后分别 `机型：Y700 五代 · TB323FU（官方包分区匹配）`/`机型：Y700 无极 · TB324ZC（包与实机分区匹配）`（整包页）；Root 页在 `BP` 判槽后写“GPT 活动槽：<X>；写入前将核对目标槽位。”。

---

# 5 临时目录 / 会话目录结构、文件名与清理

## 5.1 工作根与目录命名

工作根：`<工作盘根>\Y700FlashWork`，其中工作盘：

- 四代整包：`Path.GetPathRoot(ImageDir)`（用户选择的已解压 ROM 目录所在盘，`A/C.cs:463-477`）。
- 四代预制 Root：UI `drive` 的盘根；`drive` = “ROM 目录”输入框路径（存在目录时）否则 `<Base>`（`A/D.cs:5487-5488`），流程内再做 `Path.GetPathRoot(P_2)`（`A/aX.cs:630-635`、`391-398`）。
- 四代动态 / 五代 / 无极 Root：`Path.GetPathRoot(<Base>)`（`B/BJ.cs:844-849`、`1130-1134`、`1362-1367`）。

目录名 = `<yyyyMMdd_HHmmss>_<后缀><Guid 前 8 位 hex>`，后缀按流程不同：

| 流程 | 目录名示例 | 后缀来源 |
|---|---|---|
| 四代整包（ColorOS 6 第六版） | `20251031_193000_9f3c2a1b` | `A/C.cs:477`（无后缀） |
| 四代预制 Root（通用 .259/.358/hyperos4/multi） | `20251031_193000_root259_9f3c2a1b` | `A/aX.cs:635` |
| 四代预制 Root（旧 .259 流程） | `20251031_193000_root_9f3c2a1b` | `A/aX.cs:398` |
| 四代动态 Root | `20251031_193000_root_9f3c2a1b` | `B/BJ.cs:849` |
| 五代自动 Root | `20251031_193000_gen5_root_9f3c2a1b` | `B/BJ.cs:1134` |
| 无极自动 Root | `20251031_193000_root_9f3c2a1b` | `B/BJ.cs:1367` |
| 五代/无极整包 | `20251031_193000_package_9f3c2a1b` | `B/BE.cs:1248` |

合法性正则（`A/aB.cs:35`，清理与诊断导出的安全闸门）：

```
^\d{8}_\d{6}_(?:(?:package|root|root259|gen5_root)_)?[a-f0-9]{8}$   (IgnoreCase)
```

前置条件：工作盘必须 **NTFS**（`DriveFormat == "NTFS"`，否则“请把解压 ROM 放在 NTFS 磁盘，以便建立不占镜像副本空间的工作区。”/“现场修补工作磁盘需要 NTFS 和至少 3 GiB 空闲”）；四代 Root 要求可用空间 ≥ 3 GiB；四代整包在启用回读时要求 `Σ(programs 非 gpt sectors)*4096 + 1 GiB`。

## 5.2 会话目录内容（按流程）

以下文件均位于 `<工作根>\<会话目录>\`（下文简写为 Stage/`<Stage>`）。所有“写入/回读 XML”都由 `A.b.A(path, elements)` 生成（根 `<data>`）。

### 5.2.1 公共文件

| 文件 | 说明 |
|---|---|
| `.y700-session.json` | 工作目录标记（必须；缺失/版本不符时清理放弃） |
| `session_info.txt` | 人类可读摘要（固件名、时间、ROM 路径、选项、声明“不备份现有分区”） |
| `loader.melf` | 四代流程复制自 `<Base>\loader.melf`（五代/无极不需要；其引导镜像直接来自 gen5-root/wuji-root） |
| `port_trace.txt` | fh_loader 自动生成的通信记录；用于“本次新记录”判定（≤64 MiB） |
| `edl_handshake.json` | 仅握手重同步时写（schema 见 5.3） |
| `session_cleanup.json` | 清理结果（见 5.4） |
| `aria2_download.log` | 只出现在 `<Base>\RootCache\downloads\`，不在会话目录 |

### 5.2.2 四代整包（`A.c`，`A/C.cs`）

- `image_000.bin … image_NNN.bin`：每条非 XML 素材的别名；`gpt_*` 复制，其余建立 **NTFS 硬链接**（失败“建立镜像硬链接失败（<errno>）：<name>。未开始刷写。”）。
- `program.xml`（全部 programs，filename 换成别名）、`patch.xml`（DISK GPT patch）、`verify.xml`（启动链回读）、`full_verify.xml`（全量回读）。
- `gpt_before.xml` + `gpt_before_0..5.bin`、`gpt_after.xml` + `gpt_after_0..5.bin`。
- `verify_<label>.img`（`^(boot|abl|init_boot|vbmeta|vendor_boot|vbmeta_system|recovery)_[ab]$`）。
- `full_verify_<label>.img`。
- `session_info.txt`、`.y700-session.json`、`session_cleanup.json`。

### 5.2.3 四代预制 Root（`aX`）

- `root_gpt.xml` + `root_gpt_0..5.bin`；
- `root_compat.xml` / `root_compat_b.xml` + `compat_<partition>.img`；
- `root_boot.bin` / `root_init_boot.bin` / `root_vbmeta.bin` / `root_abl.bin`（通用流程：写入前按分区大小 `SetLength` 补零；现 ABL 与候选 ABL 哈希相同则不写 ABL。旧 `.259` 流程只有 `root_init_boot.bin` / `root_vbmeta.bin`，vbmeta 先 `Array.Resize(65536)`，写入 `init_boot_a` + `vbmeta_a` 两条）；
- `root_program.xml`、`root_verify.xml`、`root_verify_<partition>.img`；
- 切槽组（仅当目标槽 ≠ 当前槽）：`root_slot_read.xml`、`slot_backup_before_<lun>.bin`、`slot_primary_request_<lun>.bin`、`slot_backup_request_<lun>.bin`、`root_slot_current.xml` + `slot_current_<lun>.bin`、`root_slot_fresh.xml` + `slot_primary_fresh_<lun>.bin`/`slot_backup_fresh_<lun>.bin`、`root_slot_backup_write.xml`、`root_slot_backup_verify.xml` + `slot_backup_verify_<lun>.bin`、`root_slot_primary_write.xml`、`root_slot_primary_verify.xml` + `slot_primary_verify_<lun>.bin`；
- `recovery_misc_read.xml`、`recovery_misc_before.bin`、`recovery_misc_request.bin`、`recovery_misc_write.xml`、`recovery_misc_verify.xml`、`recovery_misc_readback.bin`；
- `session_info.txt`、`.y700-session.json`、`session_cleanup.json`。

### 5.2.4 四代动态 Root（`Bj` 四代分支）

- `dynamic-gpt.xml` + `root_gpt_0..5.bin`；
- `dynamic-systems.xml` + `compat_vbmeta_system_a.img`/`compat_vbmeta_system_b.img`（仅在需要双槽同系统校验时）；
- `dynamic-source-<slot>.xml` + `compat_<partition>_<slot>.img`（8 分区：boot/init_boot/vbmeta/vbmeta_system/abl/recovery/dtbo/vendor_boot，文件名保留 `compat_boot_a.img` 这种形式）；
- `dynamic-os4-source-<slot>.xml` + `compat_pvmfw_<slot>.img`（OS4 移植才用）；
- `root_<slot>_<partition>.bin`（生成镜像；boot/init_boot/vbmeta/abl 的子集）；
- `dynamic-build.json` → 复制为 `dynamic-build-<slot>.json`；
- `dynamic-slots.json`；
- `dynamic-program.xml` → 复制为 `dynamic-program-<slot>.xml`；`dynamic-verify.xml` → `dynamic-verify-<slot>.xml`；
- `root_verify_<partition>.img`；
- `recovery_misc_*`（同上）、切槽组（同上）、`session_info.txt`、`.y700-session.json`、`session_cleanup.json`。

### 5.2.5 五代 Root（`Bj.a`）

- `gen5_gpt.xml` + `root_gpt_0..5.bin`；
- `gen5-layout.json`（schema：`{schema:1, sector_size:4096, loader_version:"2.0.11.043"|"2.0.02.083", partitions:[{name,lun,start,sectors,attributes}]}`）；
- `gen5_preliminary.xml` + `gen5_source_<partition>.img`（`init_boot_<slot>`，双槽时另加 `boot_a/b`、`vbmeta_system_a/b`）；
- `gen5_root_init_boot.img` / `gen5_root_init_boot_b.img`（B 槽）；
- `gen5_root_efisp.img`（长度 = efisp 分区 `Count*4096`，前 819,200 B 为 `efisp.efi`，其余补 0）；
- `gen5-build.json`（schema：`{model:"TB323FU", manager:<pkg>, target_slots:[…], boot_slot:<slot>, init_boot_sources:{slot:源SHA256}, generated:{产物路径:SHA256}, raw_init_boot:true, vbmeta_parsed:false, hardware_tested:false}`）；
- `gen5_fresh_gpt.xml` + `gen5_fresh_gpt_0..5.bin`；
- 单分区写入组：`gen5_efisp_program.xml`/`gen5_efisp_verify.xml`、`gen5_init_boot_program.xml`/`gen5_init_boot_verify.xml`、`gen5_init_boot_b_program.xml`/`gen5_init_boot_b_verify.xml`，以及对应 `<tag>_verify.img`；
- 附加诊断通过后写 `gen5_efisp_program_check.json` / `gen5_init_boot_program_check.json` / `gen5_init_boot_b_program_check.json`（见 5.3）；
- `recovery_misc_*`、切槽组、`session_info.txt`、`.y700-session.json`、`session_cleanup.json`。

### 5.2.6 无极 Root（`Bj.B`）

- `wuji_gpt.xml` + `root_gpt_0..5.bin`；
- `wuji-layout.json`（`{schema:1, sector_size:4096, partitions:[…]}`，无 loader_version）；
- `wuji_preliminary.xml` + `wuji_source_<partition>.img`；
- `wuji_root_init_boot.img` / `wuji_root_init_boot_b.img`；
- `wuji_root_efisp.img`（长度 = efisp 分区容量，前 200,704 B 为 `efisp.efi`，余补 0）；
- `wuji_root_abl.img`（直接复制 `bin\wuji-root\abl.img`，长度必须等于 abl 分区容量 1,048,576）；
- `wuji-build.json`（同 gen5-build schema，model=`TB324ZC`）；
- `wuji_fresh_gpt.xml` + `wuji_fresh_gpt_0..5.bin`；
- 单分区写入组：`wuji_abl_program.xml`/`_verify`、`wuji_abl_b_program.xml`/`_verify`、`wuji_efisp_program.xml`/`_verify`、`wuji_init_boot_program.xml`/`_verify`、`wuji_init_boot_b_program.xml`/`_verify` + `wuji_<tag>_verify.img`；
- `recovery_misc_*`、切槽组、`session_info.txt`、`.y700-session.json`、`session_cleanup.json`。

### 5.2.7 诊断包导出时的“控制文件”白名单（`bP`，`B/BP.cs:896-966`）

诊断包只收集 68 个固定名称的控制/会话文件（`ControlNames`），包括：`dynamic-slots.json`、`dynamic-build-a.json`、`dynamic-build-b.json`、`dynamic-program-a.xml`、`dynamic-program-b.xml`、`dynamic-verify-a.xml`、`dynamic-verify-b.xml`、`gen5_init_boot_b_program.xml`、`gen5_init_boot_b_verify.xml`、`gen5_init_boot_b_program_check.json`、`wuji_abl_b_program.xml`、`wuji_abl_b_verify.xml`、`wuji_init_boot_b_program.xml`、`wuji_init_boot_b_verify.xml`、`wuji-layout.json`、`wuji-build.json`、`wuji_gpt.xml`、`wuji_preliminary.xml`、`wuji_fresh_gpt.xml`、`wuji_abl_program.xml`、`wuji_abl_verify.xml`、`wuji_efisp_program.xml`、`wuji_efisp_verify.xml`、`wuji_init_boot_program.xml`、`wuji_init_boot_verify.xml`、`gen5-layout.json`、`gen5-build.json`、`gen5_gpt.xml`、`gen5_preliminary.xml`、`gen5_fresh_gpt.xml`、`gen5_efisp_program.xml`、`gen5_efisp_verify.xml`、`gen5_efisp_program_check.json`、`gen5_init_boot_program.xml`、`gen5_init_boot_verify.xml`、`gen5_init_boot_program_check.json`、`gen5-full-program-check.json`、`wuji-full-program-check.json`、`full_flash_layout.json`、`session_info.txt`、`session_cleanup.json`、`.y700-session.json`、`识别刷写计划.json`、`edl_handshake.json`、`program.xml`、`patch.xml`、`connection_probe.xml`、`gpt_before.xml`、`gpt_after.xml`、`gpt_rescue_preflight.json`、`gpt_before_retry0.xml`、`gpt_before_backup0.xml`、`verify.xml`、`full_verify.xml`、`segment_verify.xml`、`root_gpt.xml`、`root_compat.xml`、`root_program.xml`、`root_verify.xml`、`root_slot_read.xml`、`root_slot_fresh.xml`、`root_slot_backup_write.xml`、`root_slot_backup_verify.xml`、`root_slot_primary_write.xml`、`root_slot_primary_verify.xml`、`recovery_misc_read.xml`、`recovery_misc_write.xml`、`recovery_misc_verify.xml`。另附 `port_trace.txt`（≤512 KiB 截断）、`operation_result.json`、`system_info.json`、日志末尾；总限额 32 项、单项 256 KiB（日志 512 KiB）、总 2 MiB，路径/序列号/时间自动脱敏。

## 5.3 会话 JSON schema

### `.y700-session.json`（`z`，`A/Z.cs:17-24`）

```json
{ "schema": 1, "version": "2.9.21", "directory": "<Stage 绝对路径>" }
```

创建：`FileMode.CreateNew` + UTF-8 无 BOM（`A/aB.cs:56-68`）。

### `session_cleanup.json`（`aa`，`A/aA.cs`）

```json
{
  "status": "retained" | "cleaned" | "partial",
  "finished_utc": "<DateTime.UtcNow.ToString("o")>",
  "deleted_logical_bytes": 0,
  "deleted": [ { "name": "file", "length": 123 } ],
  "warnings": [ "…" ]
}
```

### `edl_handshake.json`（`bU`，仅握手重同步）

```json
{ "schema":1, "port":"COM7", "initial_hello_missing":true, "firehose_reported_sahara":true,
  "sahara_resync_attempts":1, "state":"started|firehose_confirmed|firehose_not_confirmed",
  "partition_writes":0, "device_reset":false }
```

### `<tag>_program_check.json`（`bY`，五代附加诊断通过后）

```json
{ "schema":1, "loader":"2.0.11.043", "partition":"efisp|init_boot_a|init_boot_b",
  "lun":0, "start":0, "sectors":0, "image_sha256":"<64hex>",
  "exact_known_diagnostic":true, "exit_code":0, "fresh_trace":true,
  "ordered_ack_success":true, "readback_required":true, "image_verified":false }
```

### 切槽/动态辅助 JSON

- `dynamic-slots.json`（`bv`）：`{selected_slots:[…], boot_slot:"a"|"b", generated:{分区名:SHA256}}`；
- `dynamic-build.json`（`bV`）：`{manager:<label>, source:{分区名:SHA256}, generated:{分区名:SHA256}, signature_verified:true, stock_kernel_sha256:"55d…", prebuilt_firmware_used:false, stock_version:<原系统版本|null>, legacy_stock_signing:<bool>, abl_written:<bool>}`；
- `gen5-build.json` / `wuji-build.json`（`bX`）：字段见 5.2.5；
- `gen5-layout.json` / `wuji-layout.json`（`bw`/`bx`）：`{schema:1, sector_size:4096, loader_version(gen5), partitions:[{name,lun,start,sectors,attributes}]}`；
- `gen5-full-program-check.json`（`bz`）：`{schema:1, model:"TB323FU", loader, xml_sha256, program_rows, fresh_ordered_ack_success:true, images_verified:false, readback_requested}`；
- `wuji-full-program-check.json`（`CA`）：`{schema:1, model:"TB324ZC", scope:"wuji_common", loader, program_rows, xml_sha256, fresh_ordered_ack_success:true, images_verified:false, readback_requested}`（整包用，非 Root）。

## 5.4 自动清理与保留规则（`A/aB.cs`）

清理触发条件（调用方传参组合）：`ImagesVerified && SystemRequested && AndroidBootConfirmed && (!HasManager || ManagerInstalled)`（`A/D.cs:884` 等）。即“镜像回读通过 + 已请求启动 + 已确认 Android 启动 + 管理器已装/不需要装”。

执行前提：

1. 目标路径 `Path.GetFullPath` 去尾分隔符后，目录名必须匹配 5.1 正则，且目录存在、本身及所有祖先均非重解析点，否则“自动清理目标不是有效的本次刷机目录”/“自动清理路径包含目录链接，保留文件”；
2. `.y700-session.json` 必须存在、非链接，内容 `schema==1 && version=="2.9.21" && directory==目标（忽略大小写）`，否则“缺少本版工作目录标记，保留文件”/“工作目录标记不匹配，保留文件”。

删除集合：只删**目录第一层**、且文件名匹配 `GeneratedImage` 正则的文件（不递归）；每个文件再校验其父目录就是会话目录且非重解析点；失败记 warning 并把整体状态置 `partial`。`GeneratedImage` 正则（原文）：

```
^(?:wuji_source_[a-z0-9_]+\.img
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
  |loader\.melf)$    (IgnoreCase)
```

保留：会话目录内所有 XML、`*.json`（含 build/layout/slots/handshake/program_check/会话标记/清理记录）、`*.txt` 日志与 `session_info.txt`、`port_trace.txt`、`识别刷写计划.json`、以及任何不匹配上述正则的文件（包括用户拷入的文件）；会话目录本身保留。成功文案：“操作成功，自动清理 N 个临时镜像（逻辑大小 X.XX GiB）；日志、XML、识别计划和小型核验记录已保留。硬链接逻辑大小不等于释放空间。”；失败：“刷写结果不受影响；自动清理未完成，保留相关文件：<warning>”（状态 `retained`）。

操作日志：`<Base>\logs\<yyyyMMdd_HHmmss>_<operationKind>_<4hex>.log`（`A/D.cs:6754-6755`、`7167-7177`、`5835-5836`），UTF-8；导出诊断包时只允许该目录下的 `.log` 且文件名长度 ≤174,762 字符（超长单行跳过）。

---

# 6 安装目录已有资源 vs 必须联网下载

## 6.1 已有（随安装目录分发，离线可用）

| 类别 | 位置 | 数量/大小 | 校验方式 |
|---|---|---|---|
| 四代动态 Root 工具 | `bin\dynamic-root\` | 13 文件，41,632,368 B（39.7 MiB） | `dynamic_root_tools.json`（长度+SHA256，**不查重解析点**） |
| 五代资源 | `bin\gen5-root\`（含 `2.0.02.083\`、`2.0.11.043\`、`tools\`） | 23 文件，6,205,928 B（5.9 MiB） | `gen5_resources.json`（长度+SHA256+重解析点） |
| 无极资源 | `bin\wuji-root\`（含 `tools\`） | 15 文件，4,700,360 B（4.5 MiB） | `wuji_resources.json` |
| 四代 EDL programmer | `<Base>\loader.melf` | 1,697,740 B，SHA=`18536b40…f27cd` | `rom_manifest.json.bundled` |
| 四代刷写工具 | `bin\fh_loader.exe`、`bin\QSaharaServer.exe`、`bin\adb.exe`、`bin\aria2\aria2c.exe`、`bin\7zip\7z.exe`、`bin\fastboot.exe`、`bin\scrcpy\*` | 见表 1.2 | `rom_manifest.json.bundled`（23 项） |
| 五代/无极引导工具 | `bin\gen5-root\tools\{fh_loader.exe,QSaharaServer.exe}`、`bin\wuji-root\tools\{…}` | 见表 | 同上资源 JSON |
| 管理器 APK（三代一键 Root） | `bin\dynamic-root\{ksu,suki,apatch}.apk` | 6.5–14 MB | 同上资源 JSON |
| 控制数据 | 根目录 13 个 JSON + `root_layout.bin` + `root_download.json` | 见 1.1 | 编译进 exe 的内置资源；磁盘副本存在但不参与校验（`rom_manifest.json` 除外） |

> 结论：**四代动态 Root、五代一键 Root、无极一键 Root 全部资源已在安装目录**，可完全离线执行；管理器安装所需的 APK 也在 `bin\dynamic-root`，无需联网。

## 6.2 必须联网下载或离线导入（仅四代“预制分路”Root）

四代预制 profile 的镜像/APK（`root_profiles.json` 内 `files` 指向的所有 `.img`/`.apk`）**不在安装目录**，必须先进入 `<Base>\RootCache`：

- 下载：`new Uri(base_url, "files/<sha256>.zip")`，zip 内唯一 `payload.bin` 即目标文件；
- 或离线导入：用户选择服务器上传目录（其下 `files\<sha256>.zip`）；
- 下载基址当前为**空**：`root_download.json` = `{"base_url": ""}`，且本机没有 `root_download.local.json`；在配置 HTTPS 基址或离线导入之前，任何预制分路 Root 都会在准备资源阶段报“Root 下载服务器尚未配置。请先导入配套离线资源；配置 HTTPS 下载地址后即可按需下载。”；
- 当前安装 **没有** `RootCache` 目录，即 0/69 个对象已缓存。

预制分路每组 profile 需要的文件角色（文件名与长度固定，SHA256 见 §2.4 表与附录 A）：

| 系统分路 | 需要的文件（每 profile） | 备注 |
|---|---|---|
| `coloros6`（`original/ksu330/suki420`、`restore_coloros6`） | `init_boot.img`(8 MiB) + `vbmeta.img`(8,896 B) + `manager.apk`（restore 同样 3 件） | ColorOS 6 第六版兜底 |
| `official_1.5.10.259`（LKM/GKI/APatch） | `init_boot.img` + `vbmeta.img`(12,288) + `manager.apk`；另 `boot.img`(96 MiB)（GKI/APatch/LKM 写 A 槽都用）+ `abl.img`(1 MiB) | 5 条 profile，A 槽限定 |
| `official_1.5.10.358` | 同上（`vbmeta.img` 65,536 B） | 支持 A 槽优先 / B 槽核验后切换 |
| `hyperos4v1` | `init_boot` + `vbmeta`(6,912) + `manager.apk` + `boot`(96 MiB) + `abl.img`；另依赖 OS4 原包核验（整包页） | 必须保留配套 ABL |
| `official_1.5.10.229/.117/.063` | `init_boot` + `vbmeta` + `manager.apk` + `boot` + `abl.img`；另需用户选择的完整解压原包做 GPT/XML/启动链核验 | 无整包不能执行 |
| 全部 `restore_*` | 对应系统原版 `init_boot`/`vbmeta`(/`boot`/`abl`) | 不装管理器（`restore_coloros6` 例外：自带 KSU 3.2.5 管理器） |

下载对象全集（69 项 SHA256 / 解压长度 / zip 长度 / object_name）：

### root_objects.json（69 项，archive 合计 324536377 字节）
| sha256 | length | archive_length | object_name |
|---|---:|---:|---|
| `079d393e1a7abe1085043bcf61275646e8a80631552ef71ccbd4ad2399220b3a` | 8388608 | 2152757 | `files/079d393e1a7abe1085043bcf61275646e8a80631552ef71ccbd4ad2399220b3a.zip` |
| `08b3e9ae683389970fb216d1d45ef7db0cd13219fde90a1d4cff0b9f0a894e88` | 8896 | 4967 | `files/08b3e9ae683389970fb216d1d45ef7db0cd13219fde90a1d4cff0b9f0a894e88.zip` |
| `0aecddbbe9e692ab789e4d09139899bbb5fdadc90dd80b5e5b5330aa060b08e4` | 8388608 | 2552644 | `files/0aecddbbe9e692ab789e4d09139899bbb5fdadc90dd80b5e5b5330aa060b08e4.zip` |
| `1417081413bf7ab1de8e440ecbcb62685037c8f28f048f0f8b79e305b31ab916` | 9083665 | 8624628 | `files/1417081413bf7ab1de8e440ecbcb62685037c8f28f048f0f8b79e305b31ab916.zip` |
| `14fabc709e3f3db2cafc6143bdf82c11fe51405aca1e7c37cd594a42a20da800` | 8388608 | 2552649 | `files/14fabc709e3f3db2cafc6143bdf82c11fe51405aca1e7c37cd594a42a20da800.zip` |
| `1be26979640103487bad37d3619fac16cb84c54642c3edf4600fe7044b6f9a27` | 100663296 | 14826860 | `files/1be26979640103487bad37d3619fac16cb84c54642c3edf4600fe7044b6f9a27.zip` |
| `2335355b33b37d66547e44f36b212aee65564e9e29cda7c6ed57a5a107e47750` | 6912 | 2446 | `files/2335355b33b37d66547e44f36b212aee65564e9e29cda7c6ed57a5a107e47750.zip` |
| `24fb319af7489a8c04878ff658e9058f22ef0a0db641e69f17e16d8e42d34a21` | 65536 | 3499 | `files/24fb319af7489a8c04878ff658e9058f22ef0a0db641e69f17e16d8e42d34a21.zip` |
| `29587643edc8c56afb808624d3a3b3500958adea3001c018291660487d490337` | 100663296 | 14667286 | `files/29587643edc8c56afb808624d3a3b3500958adea3001c018291660487d490337.zip` |
| `2f20643fac551d26f20c261d9c3341064dcbfd2e45b8e87f24338a30bc065f23` | 6912 | 2446 | `files/2f20643fac551d26f20c261d9c3341064dcbfd2e45b8e87f24338a30bc065f23.zip` |
| `3209bc858e88ff0898b9b99f03f07f2942cd558b9d4b7fc0d9a05e5c9e9a411f` | 100663296 | 15129256 | `files/3209bc858e88ff0898b9b99f03f07f2942cd558b9d4b7fc0d9a05e5c9e9a411f.zip` |
| `371489d619a5cb9e972455106b08716183877449c47833d9f5c84efa6e83e26c` | 100663296 | 14728359 | `files/371489d619a5cb9e972455106b08716183877449c47833d9f5c84efa6e83e26c.zip` |
| `3c1a397d33e707e4da1f3b1d6647b70b57768db25d463b9b565fba9a9964efbb` | 12288 | 3858 | `files/3c1a397d33e707e4da1f3b1d6647b70b57768db25d463b9b565fba9a9964efbb.zip` |
| `477efb2f4368ed0d55770229979f1e0e4e40b7ca1a66ad8bd9eccacd6a498595` | 12288 | 3848 | `files/477efb2f4368ed0d55770229979f1e0e4e40b7ca1a66ad8bd9eccacd6a498595.zip` |
| `4ca9810e6355fbff0bbe4bf5ce159808e64a40d85987a11894030cd990a6bdf3` | 14084162 | 13375221 | `files/4ca9810e6355fbff0bbe4bf5ce159808e64a40d85987a11894030cd990a6bdf3.zip` |
| `4e67345130b81878a0cb8a50354f4af83b5b6889b92b8e14be5f097151e5e8f3` | 65536 | 3498 | `files/4e67345130b81878a0cb8a50354f4af83b5b6889b92b8e14be5f097151e5e8f3.zip` |
| `542b6c3e204c697530c2c63837c4d139e20ebe05216ae04004da7cd9bbea4e85` | 8388608 | 2150894 | `files/542b6c3e204c697530c2c63837c4d139e20ebe05216ae04004da7cd9bbea4e85.zip` |
| `5636a1df078d0d4c23c5dd1dad6c10a320e6f024000ce3a1ff184196db087db7` | 8388608 | 2552652 | `files/5636a1df078d0d4c23c5dd1dad6c10a320e6f024000ce3a1ff184196db087db7.zip` |
| `5912c2a22c9226fe913c6e3ed6d1f46576d0f45634119d6c4796e8db09a7eb34` | 8388608 | 2556104 | `files/5912c2a22c9226fe913c6e3ed6d1f46576d0f45634119d6c4796e8db09a7eb34.zip` |
| `5c7a1ef18b204da2adf902fc78e06ca4a9cb862d3ed186f02a8a62d1cea12ce7` | 100663296 | 14667285 | `files/5c7a1ef18b204da2adf902fc78e06ca4a9cb862d3ed186f02a8a62d1cea12ce7.zip` |
| `5f20a1de418afd8b2c24bc6483a151821f19d62b4bf1502c2364e15b9fdce3fa` | 8388608 | 2150892 | `files/5f20a1de418afd8b2c24bc6483a151821f19d62b4bf1502c2364e15b9fdce3fa.zip` |
| `5f28dc5a010c853f61121f2d4f26d70e5fa7ec4fb59a0079b827d3a5ee2103eb` | 65536 | 3501 | `files/5f28dc5a010c853f61121f2d4f26d70e5fa7ec4fb59a0079b827d3a5ee2103eb.zip` |
| `620485ae07e58d2e8b05b9a8bff547fa16225c235ecffeba345998647ab1e862` | 12288 | 2823 | `files/620485ae07e58d2e8b05b9a8bff547fa16225c235ecffeba345998647ab1e862.zip` |
| `62c98ce796edb05c609a4928a260aad99f05a6645a9ebb9a2f17e2e304f843c6` | 65536 | 3501 | `files/62c98ce796edb05c609a4928a260aad99f05a6645a9ebb9a2f17e2e304f843c6.zip` |
| `64fbd81f56e466802ff388ce064ac25cd13352d8bda93efae061a295bf774d84` | 1048576 | 230688 | `files/64fbd81f56e466802ff388ce064ac25cd13352d8bda93efae061a295bf774d84.zip` |
| `751ec8a5a4a03ab96beed64f021ad9336b3d1fc504ad83d710154808c8e69fd6` | 8388608 | 2556107 | `files/751ec8a5a4a03ab96beed64f021ad9336b3d1fc504ad83d710154808c8e69fd6.zip` |
| `7b930a18c9ba3adb5798507110d84bdc1873485540b629124551e7f3cb225315` | 100663296 | 14826833 | `files/7b930a18c9ba3adb5798507110d84bdc1873485540b629124551e7f3cb225315.zip` |
| `8104158e8186166064a27082f9b9f8c64f82e5f8f84d65175ae4c705bd2234cb` | 8388608 | 2557983 | `files/8104158e8186166064a27082f9b9f8c64f82e5f8f84d65175ae4c705bd2234cb.zip` |
| `810bd7581fac115ced98d40cd513b11599d50369f1d221553c6ef415889c3c32` | 8388608 | 2556201 | `files/810bd7581fac115ced98d40cd513b11599d50369f1d221553c6ef415889c3c32.zip` |
| `840ca0067d0e073ab37e95afb45c9c2279ecbe35dd15e07c924d9a19c1712945` | 8896 | 4965 | `files/840ca0067d0e073ab37e95afb45c9c2279ecbe35dd15e07c924d9a19c1712945.zip` |
| `847330194a115803f5f9dcfbdf1e90b528c05731e6af84242d07b87c3b19deb3` | 100663296 | 14826861 | `files/847330194a115803f5f9dcfbdf1e90b528c05731e6af84242d07b87c3b19deb3.zip` |
| `90753e562e8846661e80ecb91f822fb48440a0a72c7d584b2449b68487216657` | 100663296 | 14765755 | `files/90753e562e8846661e80ecb91f822fb48440a0a72c7d584b2449b68487216657.zip` |
| `913fdf79eda29d5f6d9c5e3ed3842a0c17fe42bb837aaffb42234a70186798ec` | 12288 | 3855 | `files/913fdf79eda29d5f6d9c5e3ed3842a0c17fe42bb837aaffb42234a70186798ec.zip` |
| `935f3d429332cfde4936e52fbbf61c6928b66010f691b20941a7ba685a857fb0` | 8388608 | 2552675 | `files/935f3d429332cfde4936e52fbbf61c6928b66010f691b20941a7ba685a857fb0.zip` |
| `9b677f4abd734e61c08804f2adda142ed4f5f895e36cbb3c1493aea70e5f7335` | 8388608 | 2150897 | `files/9b677f4abd734e61c08804f2adda142ed4f5f895e36cbb3c1493aea70e5f7335.zip` |
| `9dbb52e38cac5efa8ffb69d3ac83bcc494f4121a827570c3a187329ef5beab8a` | 8388608 | 2554491 | `files/9dbb52e38cac5efa8ffb69d3ac83bcc494f4121a827570c3a187329ef5beab8a.zip` |
| `9dd42151e6cd56776415cf9db8908f3b1b882fa32be5a0fc76fd00b8e460c258` | 8388608 | 2552651 | `files/9dd42151e6cd56776415cf9db8908f3b1b882fa32be5a0fc76fd00b8e460c258.zip` |
| `9f904aa6e49a65eea75b55057215e5ab89fcd473e497929060f4457e3ef4c88d` | 100663296 | 15129247 | `files/9f904aa6e49a65eea75b55057215e5ab89fcd473e497929060f4457e3ef4c88d.zip` |
| `a2b7c2414a14c386c743a2b33699f9a258b7f5999445a204b79d4f8223264261` | 6912 | 2443 | `files/a2b7c2414a14c386c743a2b33699f9a258b7f5999445a204b79d4f8223264261.zip` |
| `aa290c9395684e774f225f7d1df4157a29bc350eecfbc3c8d461fc675407cf52` | 8896 | 4970 | `files/aa290c9395684e774f225f7d1df4157a29bc350eecfbc3c8d461fc675407cf52.zip` |
| `b428a31dadc5db3f91620c1f4114f5ee7702e34e0789ed9bf84a878a49898f20` | 100663296 | 14765781 | `files/b428a31dadc5db3f91620c1f4114f5ee7702e34e0789ed9bf84a878a49898f20.zip` |
| `b86e96c531a983b565bb7bfe2fc8db0f33178d895af70805fd30838a4eb6f27f` | 12291672 | 11664642 | `files/b86e96c531a983b565bb7bfe2fc8db0f33178d895af70805fd30838a4eb6f27f.zip` |
| `beac1ecd8b4dbd5b6697560621d00ff06282fa6feed8ad73f288fe50530fc04f` | 65536 | 3497 | `files/beac1ecd8b4dbd5b6697560621d00ff06282fa6feed8ad73f288fe50530fc04f.zip` |
| `c086aba52332a213256f5234a332e37eb3437a2ced1f3fbe75bde1847b1f865a` | 1048576 | 230697 | `files/c086aba52332a213256f5234a332e37eb3437a2ced1f3fbe75bde1847b1f865a.zip` |
| `c197060ecb89702e7d54a4c95e29cf5e8d97369bbbb436979ab7fd6bcde7b077` | 10777987 | 10256543 | `files/c197060ecb89702e7d54a4c95e29cf5e8d97369bbbb436979ab7fd6bcde7b077.zip` |
| `c2afb48c8cb4311b9fe58c9604cac9b82d0488424ac8d669652928ac2affd6f5` | 8388608 | 2556105 | `files/c2afb48c8cb4311b9fe58c9604cac9b82d0488424ac8d669652928ac2affd6f5.zip` |
| `d133350a559e4e0f8b6540aa880be6bd6ed0c0342986f71588e153e65ef048c1` | 12288 | 3848 | `files/d133350a559e4e0f8b6540aa880be6bd6ed0c0342986f71588e153e65ef048c1.zip` |
| `d244b05e795cd902512207d7d13fed4cfbf97da0decd841c5242b0832d2cbd46` | 12288 | 3849 | `files/d244b05e795cd902512207d7d13fed4cfbf97da0decd841c5242b0832d2cbd46.zip` |
| `d3cb6a5e3c35958570ec0a162ec3ef37382f7438980af90c60d2da4381390269` | 8388608 | 2464937 | `files/d3cb6a5e3c35958570ec0a162ec3ef37382f7438980af90c60d2da4381390269.zip` |
| `d809374a6e4475e99053662c86119658d8245650e57cfbce48f0fbd469296bd7` | 8388608 | 2556103 | `files/d809374a6e4475e99053662c86119658d8245650e57cfbce48f0fbd469296bd7.zip` |
| `dae8de1ad959c6bbbf446c2800f123e75e6ad73ee68264deb7e9d88aa4e94441` | 12288 | 3855 | `files/dae8de1ad959c6bbbf446c2800f123e75e6ad73ee68264deb7e9d88aa4e94441.zip` |
| `dc44c3bb72246d612848eae6bd41571f3283eb4df20f0d1dc97238acdd6fa0e4` | 65536 | 3496 | `files/dc44c3bb72246d612848eae6bd41571f3283eb4df20f0d1dc97238acdd6fa0e4.zip` |
| `dcbd0d4175e6856faae6d8a3eade26ece189536eb947dd2348872024a2c4483a` | 100663296 | 14728359 | `files/dcbd0d4175e6856faae6d8a3eade26ece189536eb947dd2348872024a2c4483a.zip` |
| `e6352a26f44150b0bb6cbde269ef5838e664cd83b15d0ee55b2760fdc31c7fbb` | 100663296 | 14765776 | `files/e6352a26f44150b0bb6cbde269ef5838e664cd83b15d0ee55b2760fdc31c7fbb.zip` |
| `e7062378a1fe977df95341e5d3023dd510cffb283b11902a7cdbe74ba3e43885` | 1048576 | 231508 | `files/e7062378a1fe977df95341e5d3023dd510cffb283b11902a7cdbe74ba3e43885.zip` |
| `e8206b81d5523d52c96f8f2eb11dfade3e80edcc4b76b796a7f74d6f45c25033` | 8388608 | 2150889 | `files/e8206b81d5523d52c96f8f2eb11dfade3e80edcc4b76b796a7f74d6f45c25033.zip` |
| `f1986f9a9c3b2b2d5ca09aa6b9ef24226fef662f8faf5677ce1447ffcae68590` | 6569091 | 5917109 | `files/f1986f9a9c3b2b2d5ca09aa6b9ef24226fef662f8faf5677ce1447ffcae68590.zip` |
| `f4cafcba36b00aa29f05ed65d6aed20ec4f6d4121bb529e7312e2ad2ca529097` | 12288 | 2824 | `files/f4cafcba36b00aa29f05ed65d6aed20ec4f6d4121bb529e7312e2ad2ca529097.zip` |
| `e7b3a286871788f0651ec6c62e7b086b88196968acc5462c42aba71136a1ef71` | 100663296 | 14765778 | `files/e7b3a286871788f0651ec6c62e7b086b88196968acc5462c42aba71136a1ef71.zip` |
| `7a80556ee04d1aee01e11594c18f682901fb5a0ab3b06d04f1cbde9877f2a7d4` | 8388608 | 2552647 | `files/7a80556ee04d1aee01e11594c18f682901fb5a0ab3b06d04f1cbde9877f2a7d4.zip` |
| `ef4b2ac5c6567e142b8d9c95f789d22de051d76d5e7dab3c4b8863219cb427ae` | 65536 | 4018 | `files/ef4b2ac5c6567e142b8d9c95f789d22de051d76d5e7dab3c4b8863219cb427ae.zip` |
| `9cd5028dc64d2697cb1927101c27ddc50633f41a3f8b4e4c7aea5413fbcfe395` | 8388608 | 2556104 | `files/9cd5028dc64d2697cb1927101c27ddc50633f41a3f8b4e4c7aea5413fbcfe395.zip` |
| `024001c84069670408943bd1da8457eab46920c85e4544249adbabc1cbea93ff` | 65536 | 4018 | `files/024001c84069670408943bd1da8457eab46920c85e4544249adbabc1cbea93ff.zip` |
| `c16af15165b32137ce8db5a8ce92a4f267bce03c4ec18018ae52172f5bc2535b` | 8388608 | 2150891 | `files/c16af15165b32137ce8db5a8ce92a4f267bce03c4ec18018ae52172f5bc2535b.zip` |
| `f0076bf015185e9acc14bb98290131fd6fb7410f07c2d4be5f6477d430306267` | 65536 | 4023 | `files/f0076bf015185e9acc14bb98290131fd6fb7410f07c2d4be5f6477d430306267.zip` |
| `6dfc665b1adffb764a638b8da74115c11f8be98acba46fde3c368e3584f4399d` | 65536 | 2974 | `files/6dfc665b1adffb764a638b8da74115c11f8be98acba46fde3c368e3584f4399d.zip` |
| `890fbb34a96ada40fd02539dacaa63ea9e2bfeba922cf49968f480582541b172` | 1048576 | 231497 | `files/890fbb34a96ada40fd02539dacaa63ea9e2bfeba922cf49968f480582541b172.zip` |
| `92e86856b04c561b0f82ff384c1fbf25c3aace8d473d9cf5881cc1b0ad830b01` | 100663296 | 14826861 | `files/92e86856b04c561b0f82ff384c1fbf25c3aace8d473d9cf5881cc1b0ad830b01.zip` |
| `33fc5b45ae5c396ca3fc1a564d1e80a40636be99112175f92221127fef536572` | 100663296 | 15129252 | `files/33fc5b45ae5c396ca3fc1a564d1e80a40636be99112175f92221127fef536572.zip` |


## 6.3 本机安装实例盘点（2026-10-31 实测）

- `C:\Program Files\Y700Remote` 全目录 123,400,327 B（117.7 MiB，含通用工具 aria2/adb/scrcpy/7zip）；`Y700Remote.exe` 2,839,040 B。
- 51 个内置 Root 资源（13+23+15）逐项长度+SHA256 全部与 JSON 一致（无缺失/损坏）。
- `loader.melf`、`bin\fh_loader.exe`、`bin\QSaharaServer.exe`、`bin\adb.exe`、`bin\aria2\aria2c.exe`、`bin\7zip\7z.exe` 均与 `rom_manifest.json.bundled`/资源 JSON 一致。
- `RootCache\` 不存在；`root_download.local.json` 不存在；`root_download.json.base_url` 为空 → **预制分路 Root 不可用**，直到联网或导入。
- `root_profiles.json`（53,223 B）、`root_objects.json`（23,248 B）、`root_layout.bin`（24,576 B）、`gen5_resources.json`（3,389 B）、`wuji_resources.json`（2,602 B）、`dynamic_root_tools.json`（1,858 B）等控制文件齐全。

## 6.4 缺失/风险清单（移植前必须处理）

| 级别 | 项 | 说明/建议 |
|---|---|---|
| 高 | 预制分路 Root 依赖下载，当前无资源、无服务器地址 | C++ 版必须自带 `root_profiles.json`/`root_objects.json` 并实现 RootCache + aria2 等价下载/离线导入，或内置 69 个对象；否则 `.259/.358/hyperos4/multi/coloros6` 分路不可用。 |
| 高 | `bin\fh_loader.exe`（561,152 B）与 `bin\gen5-root\tools\fh_loader.exe`（481,280 B）及 QSaharaServer 两版本不可混用 | 参数/行为不同；四代用 bin 根，五代/无极用各自 tools；移植时按机型选择并校验 SHA256（见 1.2）。 |
| 高 | 四代动态 Root 需自实现 AVB/BOOT/CPIO/LZ4 全套（.NET `RSACryptoServiceProvider`/`BigInteger`/`GZipStream` 等价物） | 关键算法：AVB header/auth/aux/tail 拆分、hash descriptor 更新、chain key 替换、4096-bit RSA PKCS#1 v1.5 SHA-256 签名；boot header v4；newc CPIO；gzip、LZ4 legacy（magic 0x184C2102）。 |
| 高 | 五代/无极 efisp 免解依赖 EFI/ABL 固定哈希与 PE/ELF 头校验 | 不能在 C++ 侧放宽；efisp 必须 `819200`/`200704` B 且 SHA 固定；无极 ABL 1 MiB 固定 SHA。 |
| 中 | 四代动态 Root 的 ABL 信任仅覆盖 3 个哈希 + BK/Bk 组合 + OS4 ABL | 其它原厂 ABL 会走 “test-abl.bin 替换” 或直接中止；跨版本系统需先刷对应原厂 ABL/固件。 |
| 中 | `dynamic-root` 的 `kptools.exe` 依赖同目录 MSYS DLL（`msys-2.0.dll`/`msys-z.dll`） | 必须 `cwd=bin\dynamic-root` 启动，并按 `dynamic_root_tools.json` 校验 DLL。 |
| 中 | 五代 APatch 不支持；无极 APatch/GKI 不支持 | UI 必须隐藏/禁用，否则报错文案见 2.3。 |
| 中 | 四代预制分路的 profile 数据含“未实机验证”的候选（`.259/.358/hyperos4/multi`） | 只能按其现有核验逻辑执行；C++ 版不得放宽 hash/布局判定。 |
| 中 | 平台签名/权限：`tools\oplus.exe` 驱动安装器需要 `runas`；9008 需 Qualcomm 驱动 | 与 Root 流程解耦；C++ 版需保留 UAC 提权与驱动检测。 |
| 低 | 控制 JSON 与 exe 内嵌资源双份存在 | 程序实际读取的是**内嵌资源**（`Assembly.GetManifestResourceStream`）；磁盘上的根目录 JSON（`root_profiles.json` 等）是安装包附带副本，运行时不读取，改动磁盘副本无效。C++ 版建议编译进资源以保持一致。 |
| 低 | 中文错误文案/提示是 UI 与日志契约 | 移植时保持原文，便于对照日志与用户反馈。 |

---

# 附录 A 下载对象全集（`root_objects.json`，69 项）

见 6.2 末尾表格。

# 附录 B 关键常量

| 常量 | 值 | 出处/用途 |
|---|---|---|
| `TestKeyHash` | `7728e30f50bfa5cea165f473175a08803f6a8346642b5aa10913e9d9e6defef6` | AOSP 测试 AVB 公钥哈希（`BG.cs:21`），四代动态签名 |
| `OemKeyHash` | `7b34b55104c8f0f48ae3763b1b20990aa9f8f5f0dffb838d7e31ef506c819281` | 联想 OEM AVB 公钥哈希 |
| `StockKernelHash` | `55d1056dd3d11e8cb5ab069a6ccb041731a5d03daadcca6d611fe1f8b3952b05` | 四代原厂内核 SHA256（动态 Root 还原目标） |
| `EfispHash` | `efaee06c95adb8fbd0539c646847ada01959339851d33cc1acfdb54e617687d4` | 五代 efisp.efi |
| `EfiHash`（无极） | `be36de1232a1f57863de68b6f4f4ed3259513db6c80db96691898f83238b6239` | 无极 efisp.efi |
| `AblHash`（无极） | `8c23d4fdca37a9e49f01721242564176dd245fc286a02ae49083c6cdda7a2a7b` | 无极 abl.img |
| `dynamic_trust.abl_sha256` | `e7062378…`、`890fbb34…`、`c086aba5a52332a213256f5234a332e37eb3437a2ced1f3fbe75bde1847b1f865a` | 四代可保留的 ABL |
| `BK` 组合 | abl=`bae0d9fe40ab05348d2d756679875d4fe4aa02f146c87b670e98c778db252896`，vbmeta_system=`91cc44a5c1e584f10bac042989760c1dfa468d1bf60a174300cdfbe77a06300a` | 旧版原系统 |
| `Bk` 组合 | abl=`811489f0cefb662bccf91a89d2b50187cc1e8fb949486421fe19f820981ecae0`，vbmeta_system=`5d71d9f1384c6ec719c66caf01e28c7cd7569711bad70e8e0daf369c4755a2e1` | 旧版原系统 |
| `BN.DynamicAblHash` | `64fbd81f56e466802ff388ce064ac25cd13352d8bda93efae061a295bf774d84` | HyperOS4 v1 配套 ABL |
| `BN.OwnerVendorHash` | `311cbe47535d4fb1bcaad9c0d2808d97a132250b95f11ae30064ab9506591b51` | OS4 vendor_boot（100,663,296 B） |
| `dynamic_restore` | input `748d851802c4aa122885a40b53fd83f733fd5e5a4210fdbba4b95d2a7a1bc90c`，output `55d1056d…`，length `36,731,392`，44 处字节补丁 | APatch 内核精确还原 |
| `dynamic_legacy_init` | image `d3cb6a5e…` / init `e015304b…` / original_init `76ed01a2…` / module `5933eca4…` | 旧 KSU 3.2.5 ramdisk |
| 四代 legacy 阈值 | 固件版本 `< 1.5.10.183` | `Bb.Legacy` |
| 四代 GKI 内核 | `6.6.102-android15-8zakozako` | GKI 分支 |
| Android boot 头 | `ANDROID!`，header_version=4（+40），kernel_size +8，ramdisk_size +12，+1580 必须 0 | `BH.B/D` |
| init_boot ramdisk 压缩 | gzip `1F 8B` 或 LZ4 legacy magic `0x184C2102`（407642370） | `BH.b/c` |
| CPIO | newc `070701`，13×8 hex，名字 +110，512 对齐，`TRAILER!!!` | `BH.C/A` |
| EFI PE 校验 | `PE\0\0`，machine `43620`(0xAA64)，optional magic `523`(0x20B)，subsystem `10` | 五代/无极 efisp |
| ABL ELF 校验 | `\x7fELF`、class=1、data=1、`e_machine==40` | 无极 abl |
| 会话正则 | `^\d{8}_\d{6}_(?:(?:package\|root\|root259\|gen5_root)_)?[a-f0-9]{8}$` | `aB` |
| 槽位属性位 | active=`0x4000000000000`，unbootable=`0x80000000000000`；切槽改 entry+54，boot 特例 `0x3F`/`(x&0xF8)\|0x02` | `BP` |
| aria2 | 8 连接、TLS≥1.2、`user-agent=Y700Flash/2.2`、`max-tries=4` | 下载 |
| 签名算法 | AVB：`RSASSA-PKCS1-v1_5` + SHA-256，4096-bit | `Bg` |

# 附录 C 反编译证据索引（类/方法 → 文件行号）

| 主题 | 位置 |
|---|---|
| `<Base>`、SHA256、安全路径、GPT 解析、program XML、回读校验 | `A/B.cs:44,55-91,144-208,226-234,249-275` |
| 资源结构 `A.A` | `A/A.cs` |
| 会话清理/命名 | `A/aB.cs:12-165` |
| 设备身份 `aL` | `A/aL.cs:13-272` |
| 管理器 profile `aW` + root_profiles 加载 | `A/aW.cs:14-249` |
| 四代预制 Root 流程 | `A/aX.cs:334-935` |
| 四代整包刷写 + 管理器安装 | `A/C.cs:356-638,655-827` |
| 外部进程执行器 | `C/Cd.cs:98-201` |
| 输出解析/握手重试 | `A/aT.cs:16-141,142-306` |
| EDL 上传/探测 | `A/aS.cs:12-96`；进入 9008 `A/aG.cs:12-99`；重启标记 `A/aV.cs:339-422` |
| 会话/诊断 | `B/BP.cs:880-1199` |
| 动态管理器 + AVB | `B/BG.cs:19-458` |
| 四代动态构建 + 三代 Root 执行器 | `B/BJ.cs:43-250,252-1510` |
| boot/init_boot/CPIO/LZ4 | `B/BH.cs:93-557` |
| 五代资源/引导/布局 | `B/BL.cs:118-209,243-382` |
| 五代附加诊断 + 无极资源/引导/布局 | `B/BM.cs:102-175,318-602` |
| 槽位判定/切槽 | `B/BP.cs:22-513,514-637` |
| 四代原系统签名分路 | `B/BB.cs:66-268` |
| 机型注册表/识别 | `B/BD.cs:87-129`（`Bd`）；`B/BE.cs:56-171` |
| 设备 facts 采集 | `B/BT.cs:15-274` |
| 识别结果/推荐 | `B/BU.cs:13-492` |
| RootCache 下载/导入/清理 | `B/BS.cs:21-791`；对象索引 `B/BR.cs:13-71`；aria2 `A/aM.cs:17-320` |
| 四代 `.358` / HyperOS4 / `.259` / 多版本原厂 | `B/BA.cs:18-266`、`B/BN.cs:14-245`、`A/aY.cs:17-62`、`A/aZ.cs:17-86` |
| 四代整包 manifest 模型 | `A/A.cs:13`（`a` 类）；`rom_manifest.json` |

