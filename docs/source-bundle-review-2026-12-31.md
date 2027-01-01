# 第三方工具源码包评估（2026-12-31）

> 评估对象：
>
> `C:\Users\Administrator\Downloads\工具源码等36个文件\工具源码`
>
> （17 个包）
> 解压位置：
>
> `E:\flashtool\tmp\src_review`
>
> （7z 解压，约 3.7 GB，可随时删除；原目录未改动）
> 对照基线：
>
> `src/cpp`
>
> 、
>
> `src/beta-1.0`
>
> （Rust）、
>
> `CHANGELOG.md`
>
> 、
>
> `docs/COMPLIANCE.md`

## 一句话结论

17 个包里真正还值得往 KunClient 里拿的只有 **3 个半**：

**xiaom op rom 的欧加 ROM 直链数据**、**Shawu\_Tool 里的 4 个独立能力**（AVB 签名库 / 小米 OTA 查询 / EROFS・EXT4 浏览 / 设备代号表）、

**scatter 转 xml 的小工具逻辑**；另外 scrcpy 的载荷校验脚本可借鉴。

其余是「已经用过」「功能重复」或「触碰 COMPLIANCE 红线」，不用再花时间。



***

## 一、值得拿的（按性价比排序）

### 1. xiaom op rom（小洺 ROM 下载器）—— 只要数据，不要工程



* 本质：WinRAR SFX 套 .NET 8 WinForms，恢复工程在 `restored\ROMDownloader\MainForm.cs`（629 KB）。

* 数据：**318 个机型、4050 条 ColorOS /realme（欧加系）官方 ROM 直链**（`allawnofs.com`），

  按「机型 → 版本字典（版本号 + 稳定 / 测试版 → URL）」内联在 `GetROMData()` 里，2025 年中的快照。

* 用法：抽成 JSON（机型 / 版本 / URL / 大小可选）即可挂到 `kc/cloud/FirmwareCatalog`

  或官网下载区，做一个「ROM 下载」页；不需要搬 C# 代码。

* 注意：链接是带日期的 CDN 地址，可能有时效，入库前先抽样 HEAD 校验一遍。

### 2. Shawu\_Tool（`decompiled_src\Shawu_Tool_full.cs`，1.5 MB 单文件、146 个类）

整包与 KunClient 高度重复（Sahara/Firehose、MiAuth、Super、Payload、OCDT 都已有），

但下面 4 件是 KunClient 目前**没有或只有雏形**的，且大多独立成类、好剥离：



| 能力                                                                 | 位置                                                                          | 对应 KunClient 现状                                                   |
| ------------------------------------------------------------------ | --------------------------------------------------------------------------- | ----------------------------------------------------------------- |
| 通用 AVB 签名库（纯 C#，无 P/Invoke，SHA256/SHA512 × RSA2048/4096/8192/NONE） | `avb_sign_lib\AvbSign.cs`（28 KB，可独立编译）                                      | 只有 Y700 用的 `kc/root/avb`（解析 / 验签 / 重签），没有「自定义 key 重签 vbmeta」的通用工具 |
| 小米 OTA 查询（`miotaV3.php`，AES key `miuiotavalided11`，区域映射）           | `XiaomiOtaService`                                                          | 全仓库搜不到 `miota`，没有这个工具                                             |
| EROFS / EXT4 镜像浏览器（列目录、读文件）                                        | `ErofsBrowser` / `Ext4Browser` + `SuperPartitionReader` / `Lz4Decompressor` | `SystemVersionReader` 只是读 build.prop，不是浏览器                        |
| 机型代号表（PLZ110→一加 15T …）与小米设备表（code / 品牌 / 中英文名）                     | `OcdtService.DEVICE_CODE_TO_MODEL`、`OjsbService.XiaomiDeviceEntry`          | `OcdtGenerator` 有 projId 表，但没有这份代号→机型字典                           |



* 不建议搬：`HideEnvironmentService`（隐藏 root 环境，对抗检测类）、`DetectionLists`（反逆向进程名单）。

* 整包来源是反编译文本，照抄注意重写命名与注释，别复制原作者的 UI 文案。

### 3. scatter 转 xml（`scatter 转xml\反编译工作区\src\scatter_to_xml.py`，约 200 行）



* 把 MTK scatter 的 `partition_name / physical_start_addr / partition_size / file_name`

  转成高通格式 `rawprogram.xml`（`<program label num_partition_sectors start_sector physical_partition_number="0">`），

  给 Easy JTAG 一类工具救砖用。

* 逻辑极短（解析 + 拼 XML），KunClient 已有 `ScatterParser` + `RawProgramParser`，

  在「安卓工具」里加一个「scatter → rawprogram.xml」导出即可，工作量小。

* 属于小众救砖向功能，优先级低于 1、2。

### 4. scrcpy（香菜投屏）—— 只借鉴打包校验思路



* Python + Nuitka 的 scrcpy 启动器，亮点是 `payload_manifest.py` / `verify_payload_manifest.py`

  对 11 个随包文件（adb /scrcpy/server /dll）做哈希清单校验，以及 `sign-release.ps1` 等签名脚本。

* KunClient 已经自带 scrcpy 和投屏页，功能重复；可把「随包二进制哈希校验」的思路用在

  platform-tools /scrcpy 的防替换检查上。



***

## 二、已经用过 / 功能重复（不用再投入）



| 源码包                    | 是什么                                                                                                                       | 结论                                                                                                                              |
| ---------------------- | ------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------- |
| MiUfsProbe、字库检测        | 同一工具的原始 exe + 恢复工程（WPF/.NET48，9008 UFS/eMMC 厂商探测）                                                                         | **已落地**：`kc/devices/StorageBrandProbe` 头注释写明来源 MiUfsProbe，EDL 页「字库牌子」就是它                                                        |
| 小月 edl9008             | C++/Win32 Sahara+Firehose（dll+cli）：minoauth 内置签名、OPPO VIP、拆分 super 直写、GPT patch、授权门                                       | 与现有 EDL 栈（swt-edl 的 VIP/sig、`DynamicSuper`、`RawProgramParser.hasSplitSuper`、Rust `xiaomi_sig`）重叠；只适合当协议对照参考，别搬它的 license/obf 那套 |
| antumbra-gui（penumbra） | Rust + Tauri，小米 9500 no-auth 工具；含 SLA、xflash/xml DA、漏洞利用链（kamakiri/heapbait/carbonara）、RPMB                               | `CHANGELOG` / `COMPLIANCE` 已记录参考过 penumbra（只参考流程 / 格式）；新增的免授权与 exploit 部分属 COMPLIANCE §3.4 红线                                   |
| xiaomi auth（前 2 个脚本）   | `xiaomi_edl_auth.py`（EDL 挑战→签名）、`xiaomi_fdl_auth.py`（FDL token→stage→oem edl）                                             | 流程已实现（`xiaomi_sig` / `FdlAuthDialog` / MI 踢 EDL）；留作协议说明即可                                                                       |
| publish aot            | Avalonia/.NET9 NativeAOT 刷机工具恢复工程（105 cs、23 服务：Sahara 229KB、Firehose 160KB、Patch 162KB、Payload 264KB、Mtk 247KB、AVB 33KB…） | 可当协议**资料**翻；含 `MtkExploit`+`KamakiriPayloadData`（漏洞利用载荷）和 `SlaKeyEntry`（MTK SLA 私钥表）→ 红线，不搬                                     |
| OneToolBox             | .NET4.8 WPF 刷机工具箱（10 个页面 ViewModel：Edl/Fastboot/Payload/Rom…），部分混淆名未还原                                                    | 与 KunClient 重复度最高，没有独特亮点，不建议投入时间                                                                                                |



***

## 三、不采用（红线 / 无关）



| 源码包                                                   | 是什么                                                                                                            | 原因                                                   |
| ----------------------------------------------------- | -------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------- |
| MiUnlockTool                                          | .NET48 WPF「小米 8 Elite 一键解锁 BL」（SM8750/SM8850）：`erase frp`、刷 gpt、`fastboot boot Unlocking-*.img`、LD\_PRELOAD 提权 | 直接 `erase frp`，与 COMPLIANCE §3.1「不提供清除 FRP」冲突；且靠漏洞解锁 |
| vivo ubl（`lk-unlock.py` / `lk_oneclick.py`）           | vivo LK 镜像证书绕过 / 一键制作                                                                                          | CHANGELOG 1.0.11 已明确「不含 vivo LK 修补等敏感能力」             |
| xiaomi auth / `frp_unlock_demo.py`                    | 授权擦 FRP 的挑战 - 应答演示                                                                                             | FRP 红线                                               |
| SecurityDisabler                                      | .NET8 WPF 关闭 / 恢复 Windows Defender                                                                             | 与刷机无关，且属杀软对抗                                         |
| 一键杀蠕虫                                                 | .NET4.0 WinForms Synaptics 蠕虫清除（内嵌 EncryptSynaptics 载荷）                                                        | Windows 触摸板固件修复工具，与项目无关                              |
| Qingchi Auto MTK-V6 OS 2 / QingChi MTK V6 (Hyper 2.0) | 两个几乎相同的包：SPFlashToolV6 的登录 / 授权客户端恢复源码（登录→构造 blob→向服务器申请授权→写 decode）+ 原工具目录                                    | 第三方付费授权服务客户端，KunClient 不依赖 SPFlashTool，用不上           |



***

## 四、建议的下一步



1. **抽 xiaom op rom 数据**：`MainForm.cs` 的 `GetROMData()` → JSON（318 机型 / 4050 链接），抽样验证链接后可接 FirmwareCatalog 或官网。

2. **移植&#x20;**`XiaomiOtaService`：`miotaV3.php` 请求 + AES 参数，做成「小米 OTA 查询」安卓工具（约 200 行）。

3. **合并&#x20;**`avb_sign_lib`**&#x20;能力**：给 `kc/root/avb` 补「自定义 key 生成 / 重签 vbmeta」，对照 AvbSign.cs 的算法表与描述符编码。

4. **EROFS/EXT4 镜像浏览**：对照 `ErofsBrowser` / `Ext4Browser`，给「安卓工具箱」加只读浏览（看 system.img 里有什么）。

5. **scatter → rawprogram.xml 导出**（低优先）。



***

## 五、「已落地」四条线的对照审计（2026-12-31）

### 1. 字库牌子（StorageBrandProbe/Runner vs MiUfsProbe）✅ 无问题



* 厂商正则 `INFO:\s*(ufs|emmc)\s*:\s*([^"<\r\n]+)`、chip serial 正则与原版逐字符一致（另加了 CaseInsensitive / `$` 边界，属安全扩展）。

* `ProgrammerPattern` 正则原样照抄核实无误；lite=0 /devprg=1 / 其他 = 2 + 名称排序同口径（原版 ProgramHost.cs `_2000()`）；images 子目录下钻一致，还修了「根目录就叫 images 时误往下钻」的边界。

* 良性差异：storageType 存大写（原版小写，仅显示）；Runner 额外支持「引导已传完 / 已在 Firehose」状态与 getstorageinfo 兜底。判定比原版更宽，不会更严。

### 2. 小米内置签名（xiaomi\_sig.rs vs edl9008）✅ 字节级一致



* 5 条签名解码后与 edl9008 `kSigHex`（QCEDLSENDFH-MI\_NOAUTH sig1..sig5）**逐字节相同**（sha1 一一对应，仅顺序不同：kun#0=sig1、#1=sig4、#2=sig3、#3=sig5、#4=sig2；两边都是按序尝试、命中即停，顺序差异无功能影响）。

* edl9008 的 `kSigB64` 两条是 sig4/sig1 的重复，无新增内容，KunClient 没漏。

* 两处字符修正实锤必需：#0 原串 345 字符（非法 Base64）、#4 解出 262 字节；修正后 5 条全部 256 字节，测试已钉死。

* 认证流程与 `xiaomi_edl_auth.py` / edl9008 `sendSig` 相同（req→blob→`<sig size_in_bytes=N>`→ACK→raw N 字节→Authenticated）。

* AGPL 声明义务已履行（NOTICES 文件 + 模块头 + 测试守护）。

### 3. 拆分 super 直写（DynamicSuper vs edl9008 superlp）✅ 一致且更严



* liblp 字段偏移与双 SHA256 校验全对（geometry magic 0x616C4467 + struct\_size + 清零校验；header magic 0x414C5030、header\_size 128/256、tables 哈希）。

* 元数据区布局（保留区 4096 + 主 / 备 geometry + 2×slotCount 个 padded 槽）与 liblp /edl9008 相同；2026-11-14 的两处修复（保留区不是冗余、extent 下界压元数据区）批注在案。

* 比 edl9008 更严：4096 对齐按字节判、不越 super 尾、不压 LP 元数据区、镜像超 extent 拒绝、写入前重建计划交叉校验。edl9008 只查 `targetData % 8`。无问题。

### 4. OPPO VIP（Firehose::initializeOplusVip vs edl9008 oppovip）⚠️ 两处差异 + 无实机回归



1. **Sign 不补零**：参考实现把 Sign blob 补零到 4096 字节包再发；KunClient `sendVipFile` 按文件原样发。若 loader 要求 4096 包会被拒（参考代码注释明确写了「padded with zeros to a 4096-byte packet」）。

2. **verify 等响应**：参考实现发 `<verify value="ping" EnableVip="1"/>` 后**不等&#x20;**`<response>` 直接写 raw blob（设备此时等的是 blob）；KunClient 用 transact 等 15 秒 ACK 才发 Sign—— 若设备不回 ACK 会超时失败。

3. 顺序差异：参考为 digest→configure (VIP)→verify→sign→sha256init→nop；KunClient 为 digest→verify→sign→sha256init→configure (VIP)，结尾无 nop。

4. **2026-11-28 实机回归报告明确「本机无 OPPO VIP 三件套，**`edl vip`**&#x20;未执行」**—— 该路径从未实测。

* 建议：拿到一套真 OPPO Digest/Sign 后实测一轮；若 verify 不回 ACK，改成 raw 写 + 收尾读判定，并顺手验证 Sign 是否需要补 4096。这是「可用性风险」，不影响已验证的 EDL 主链路。

* 顺带：edl9008 的 configureVip 里 `ZLPAwareHost` 是它的笔误，KunClient 用的是正确的 `ZlpAwareHost`。

### 5. penumbra 参考 ✅ 合规在案



* `THIRD_PARTY-NOTICES-COPIED-CODE.md` §2 逐模块列了参考范围；`kun-mtk/src/exploit.rs` 仅占位（Kamakiri/Carbonara/HeapBait 全部返回 `NotApplicable`，有测试机械证明），无利用算法与载荷。
---

## 六、Rust 版（src/rust2）审计与「值得拿的」落地（2026-12-31）

> 本轮只动 Rust 版（用户口径「只针对 rust 版本」）；此前对 C++ 字库牌子的改动已 `git checkout` 还原，
> 补丁留档在 `tmp/src_review/cpp_storagebrand_parity.patch`。

### A. 已落地四条线的 Rust 审计

| 线 | Rust 位置 | 结论 |
|---|---|---|
| 字库牌子（MiUfsProbe） | `kun-edl/src/chip.rs`、`kun-cli edl chip-info` | **有问题，已修**：原 `parse_storage_vendor_line` 把 storage_type/vendor 都转大写、把 `>` 当终止符、结尾裸 `INFO: emmc` 也算命中，与 `StorageProbeResult.FromText` 不一致。新增 `kun-edl/src/storage_brand.rs` 逐字符同口径（parse / compact rawLine 180 截断 / 厂牌名表 / ProgrammerPattern + lite>devprg 排序 / 9008 端口判据 + 自然序）；`chip.rs` 的 `parse_storage_vendor_line` 改为委托它；`FirehoseClient` 新增 `observed_messages()/observed_text()`；`edl chip-info` 改为「只发 NOP + storage_brand 解析 observed_text」，结果新增 `rawLine` / `brandTitle`。`kun-edl` 测试同步更新并全过（lib 31 + protocol 37）。 |
| 小月edl9008（EDL 栈） | `kun-edl/{sahara,firehose,vip,xiaomi_sig}.rs`、`kun-storage/dynamicsuper.rs` | `xiaomi_sig` 与参考逐字节一致；`dynamicsuper` 与 §5 结论一致（4096 对齐 / 元数据区下界 / 越界检查都在）；**OPPO VIP 与 C++ 同源同问题**：Sign 不补零到 4096、`<verify EnableVip=1>` 用 transact 等 ACK 15s 才发 Sign（参考实现是 raw 写不等响应对）、顺序 digest→verify→sign→sha256init→configure（参考为 digest→configure→verify→sign→sha256init→nop）、结尾无 nop。`vip_order_contract.rs` 钉住的是「认证先于 configure」这层顺序（源自 2026-12-06 真机报错）。仍无 OPPO VIP 三件套实机回归 → 记「待实机校验」，未盲改。 |
| penumbra | `src/rust2/THIRD_PARTY-NOTICES-COPIED-CODE.md` §2、`kun-mtk/src/exploit.rs` | 合规在案；exploit 只有占位（Kamakiri/Carbonara/HeapBait 返回 NotApplicable），无利用算法与载荷。 |
| xiaomi auth 前 2 个脚本 | `kun-edl/firehose.rs::authenticate_xiaomi_*`、`kun-cli edl fdl-mi` | 与 `xiaomi_edl_auth.py` / `xiaomi_fdl_auth.py` 同流程；无需改动。 |

### B. 「值得拿的」Rust 落地（新增模块，均带单测）

| 项 | 新增文件 | 公开接口（摘要） | 测试 |
|---|---|---|---|
| 欧加系 ROM 直链目录 | `crates/kun-app/resources/oplus_rom_catalog.json`（719 KB，318 机型 / 4050 条）+ `crates/kun-app/src/oplus_rom.rs` + `tools/extract-oplus-rom-catalog.py`（生成脚本） | `builtin_catalog()`、`parse_catalog()`、`search()`、`versions()` | 3 |
| AVB 2.0 解析 / 签名 | `crates/kun-storage/src/avb.rs`（`rsa`+`sha2` oid 特性，均在工作区锁内） | `parse_image_info`、`parse_vbmeta_blob`、`generate_vbmeta_blob`、`add_hash_footer`、`read_public_key_pem`、`detect_key_algorithm`、`compute_hash`、`AvbAlgorithm::from_name` | 4（含私钥签名→公钥验签闭环） |
| 小米 OTA（miotaV3） | `crates/kun-app/src/xiaomi_ota.rs`（`aes` 0.8，复用锁内版本） | `build_query_json`、`build_request_body`、`parse_ota_response`、`query_ota`、`aes_cbc_encrypt/decrypt` | 6 |
| EROFS / EXT4 镜像浏览 | `crates/kun-storage/src/imagefs.rs`（`sysver::lz4` 改名 `lz4_decompress` 并 `pub(crate)` 复用） | `ImageFs::open/from_bytes/kind/list_dir/read_file`、`FsEntry` | 3（合成 ext4 / erofs 最小镜像） |
| 欧加机型代号表 | `crates/kun-storage/src/device_codes.rs` | `oplus_model_name(code)`、`oplus_device_code(model)`、`OPLUS_DEVICE_CODES`（60 条） | 2 |
| MTK scatter → rawprogram.xml | `crates/kun-mtk/src/scatter_xml.rs` | `scatter_to_rawprogram_xml`、`convert_scatter_file` | 3 |
| 随包载荷 SHA-256 清单 | `crates/kun-app/src/payload_manifest.rs` | `build_manifest`、`verify_manifest`、`PayloadManifest::from_json/to_json` | 3 |

CLI 接线（`kun-cli`）：`tools xiaomi-ota`、`tools oplus-rom [--search …] [--version …]`、
`tools avb-info --file`、`tools avb-hash-footer --image --key --partition --out`、
`tools image-ls --file [--path]`、`tools image-cat --file --path [--out]`、
`tools payload-manifest --dir --files / --verify`、`mtk scatter-xml --file [--out]`。

第三方声明：`src/rust2/THIRD_PARTY-NOTICES-COPIED-CODE.md` 新增 §4（逐项来源 / 使用位置 / 许可说明）。

### C. 测试证据（2026-12-31，MSYS2 PATH 下 `cargo test --offline`）

- kun-storage：126 passed（新增 avb 4 + imagefs 3 + device_codes 2）
- kun-app：189 passed（新增 xiaomi_ota 6 + oplus_rom 3 + payload_manifest 3）+ 集成 9/7/2/2
- kun-mtk：159 passed（新增 scatter_xml 3）+ 契约 6
- kun-edl：31 passed（lib，含 storage_brand 6）+ 37 passed（protocol）
- kun-cli：单元 + 集成 10 / 11 / 7 全过；`cargo check -p kun-ui -p kun-server` 通过
- 构建必须先 `PATH=E:\msys64\mingw64\bin;…`（raw-dylib 需要 dlltool/gcc，见 `build-release.sh`）

## 七、「全部落地」：新能力接进 Rust 产品（2026-12-31）

> 在 §六（库 + CLI + 单测）基础上，把新能力接进 Slint UI 与现有产品流程。

### A. AndroidToolsPage 新增 6 个工具入口（全部走真实 `cli ...` 子命令）

| 卡片 | 弹窗字段 | 实际命令 |
|---|---|---|
| AVB 信息 | 镜像路径 | `cli tools avb-info --file "<镜像>"` |
| AVB 签名 | 镜像 / RSA 私钥 PEM / 分区名 | `cli tools avb-hash-footer --image "<img>" --key "<pem>" --partition <名>`（`--out` 缺省 = `<img>.avb`） |
| 镜像浏览 | 镜像路径 / 镜像内目录（留空 = 根目录） | `cli tools image-ls --file "<img>" --path "<dir>"` |
| 小米 OTA 查询 | 机型代号 / 当前系统版本 / Android 版本 | `cli tools xiaomi-ota --codename <c> --version <v> --android <a>` |
| 欧加 ROM 直链 | 关键词 | `cli tools oplus-rom --search "<关键词>"` |
| scatter 转 XML | scatter.txt 路径 | `cli mtk scatter-xml --file "<scatter>"` |

- `AndroidToolsPage.slint` 新增 `TwoFieldDialog` / `ThreeFieldDialog` 组件（`ToolDialog` 的 2 / 3 字段版，命令按 prefix→字段→middle→字段→suffix 拼接）。
- 弹窗结果区改成可滚动 `Flickable`（ROM 目录 / 镜像目录输出可能几十行），弹窗高度按字段数 380 / 420 / 500 px。
- 新字段全部默认留空、开关默认 false（沿用「不写死假路径 / 假机型 / 假版本」约定）。

### B. 字库牌子（MiUfsProbe 同口径）接进 UI 主流程

- `edl_bridge::find_programmer`：9008devprg 多镜像 XML 检查之后，先走 `kun_edl::storage_brand::find_programmer_in_directory`（`images*` 子目录 + ProgrammerPattern + `prog_firehose_lite.elf` > `*devprg*` > 其它），找不到才回落原通用启发式。
- `edl_bridge::prefer_edl_ports`：改用 `storage_brand::is_qualcomm_edl_port`（只认 9008 / QDLoader / "Qualcomm HS-USB"，`QUSB_BULK` 不再排前）+ `natural_port_key` 自然序（COM2 在 COM10 前）。
- `edl_job::handle_event` result 分支：新增 `result_device_readings`，同时兼容 `storage-info`（`storageVendor` / `storageProduct`）与 `chip-info`（`vendor` / `product` / `brandTitle`）字段命名；字库牌子结果把「存储型号」列显示为 `brandTitle`（如「三星 Samsung」）。

### C. 其它接线

- `external_tools::scrcpy_start`：scrcpy 目录存在 `payload-manifest.json` 时，启动前用 `payload_manifest::verify_manifest` 校验（缺失 / 大小不符 / SHA-256 不符 / 非普通文件都拒绝启动）；没有清单时放行，不改变现有部署。
- `xiaomi_ota::query_ota`：ureq 改用带 20 秒全局超时的 Agent（UI 弹窗同步等待 CLI 返回，避免网络卡住界面）。
- `kun-cli`：新增 `tools device-code --code <代号> | --model <机型名>`；`storage ocdt-generate` 的 `ocdt` 事件新增 `modelName`（`device_codes` 表反查）；`tools avb-hash-footer` 早校验空 `--partition`。

### D. 测试证据（2026-12-31，MSYS2 PATH 下 `cargo test --offline`）

- kun-ui：`cargo test -p kun-ui --offline --no-fail-fast` 全绿 —— unit 75（73 passed / 2 ignored，含新增 edl_bridge 2 条、edl_job 1 条）+ 16 个集成测试二进制（含新增 `firmware_tools_contract.rs` 3 条：compliance 4 / dialog_contract 9 / dialog_pages_contract 7 / firmware_tools_contract 3 / lun_and_table_contract 6 / menu_contract 8 / mode_contract 4 / mtk_flash_status_contract 7 / mtk_mode_contract 13 / mtk_readings_contract 9 / real_features 6 / removed_features_contract 3 / sys_contract 3 / user_feedback_contract 22 / vip_dialog_contract 10 / xiaomi_flash_contract 4）。
- kun-cli：`tests/cli.rs` 新增黑盒 3 条（`device-code` 双向 / `oplus-rom --search 一加13` / `avb-info` 非 AVB 镜像报 `avb` 错误）；`cargo test -p kun-cli` 全过。
- kun-app：190 passed（新增 scrcpy 载荷清单被测 1 条）。
---

## 八、1.0.18（src/beta-1.0）移植与独立窗口化（2027-01-01）

> 用户口径：「这些都是给 1.0.18 版本那个项目做的」「只针对 rust 版本」「我不要你做卡片 做成一个窗口类似一键 root 的那种」
> 「还有一个欧加 p 解包那个页面也做成窗口」。§六/§七 的落地在 `src/rust2`（4.0.0）验证过，本轮把它**原样移植到 `src/beta-1.0`（1.0.18）**，
> 并把新工具从「卡片」改成独立顶层窗口。`src/rust2` 不再改动。

### A. 库层 + CLI 移植（与 §六 B 同源，代码从 rust2 拷入）

| crate | 新增 / 改动 | 测试 |
|---|---|---|
| kun-storage | 新增 `avb.rs` / `imagefs.rs` / `device_codes.rs`；`Cargo.toml` 给 `sha2` 开 `oid` 特性并加 `rsa = "0.9"`（lock 内已有）；`sysver.rs` 的 `lz4` 改 `pub(crate) lz4_decompress` 供 imagefs 复用 | `cargo test -p kun-storage -- avb imagefs device_codes` 9 passed |
| kun-edl | 新增 `storage_brand.rs`（MiUfsProbe 同口径）；`firehose.rs` 新增 `observed_messages` / `observed_messages()` / `observed_text()`（`observe_messages` 循环里记原文，<4096）；**不改** beta 的 `chip.rs::parse_storage_vendor_line`（beta 现有测试依赖大写口径），字库牌子精确口径只走 `storage_brand` | `storage_brand` 6 passed |
| kun-app | 新增 `xiaomi_ota.rs` / `oplus_rom.rs` / `payload_manifest.rs` + `resources/oplus_rom_catalog.json`（719 KB）；`Cargo.toml` 加 `aes = "0.8"`；`external_tools.rs::scrcpy_start` 加 `verify_scrcpy_payload`（有 `payload-manifest.json` 才校验，无清单放行） | 新模块 12 + scrcpy 1 passed |
| kun-mtk | 新增 `scatter_xml.rs` | 3 passed |
| kun-cli | `tools` 新增 `xiaomi-ota / oplus-rom / avb-info / avb-hash-footer / image-ls / image-cat / payload-manifest / device-code`；`mtk scatter-xml`；`storage ocdt-generate` 结果加 `modelName`；`edl_chip_info` 加 `storage_brand::parse_storage_brand(&fh.observed_text())` 兜底并输出 `rawLine` / `brandTitle` + 「字库回包原文」log | `cargo test -p kun-cli --offline` 全绿 |

### B. UI：卡片 → 独立顶层窗口（本轮新增，beta-1.0 的 kun-ui）

| 窗口 | 文件 | 要点 |
|---|---|---|
| 镜像与 ROM 工具（新） | `ui/ImageToolsDialog.slint`（新增） | `inherits Window`，560×600 固定，标题「KunClient · 镜像与 ROM 工具」，与 RootDialog 同款；六个 SelectChip 工具（AVB 信息 / AVB 签名 / 镜像浏览 / 小米 OTA 查询 / 欧加 ROM 直链 / scatter 转 XML）+ 各自参数（文件行带「选择…」走 `pick-image-tool-file(kind)`）+ 主按钮 + 状态行 + 可滚动原始输出 + 「关闭」。命令照 §七 A 的六条 `cli …` 拼接；Rust 侧 `image_tools_dialog.global::<ActionBridge>().on_run` **后台线程** `dispatch_action`，完成后 `invoke_from_event_loop` 回写小窗自己的 `it-busy / status / output`；打开前 `sync_theme_globals(&app.global::<Theme>(), &d.global::<Theme>())`，`center_window_before_show(…, (560.0, 600.0), WindowFrame::Fixed)` |
| ROM 工具箱（OFP 解包 / Meta Super 合成） | `ui/RomToolsDialog.slint`（Rectangle → Window） | `inherits Window`，620×456，高级选项展开自动长高到 512（`preferred-height: root.advanced-open ? 512px : 456px`），去掉主窗覆盖层用的 `TouchArea` / 边框圆角；内部页签 / 命令 / 回调不变。Rust 侧 `let rom_tools_dialog = RomToolsDialog::new()?`，`on_show_rom_tools` → `show_rom_tools_dialog_window`（同步主题、非生成中才清状态、`(620.0, 456.0)` + `WindowFrame::Resizable` 居中后 show）；小窗自己的 `on_run` 里保留 `cli storage rom-build … --yes` 后台分支（写入小窗 global），其余同步派发；`on_close_dialog` → hide；`on_navigate(k)` → hide + `app.set_current_page(k)` + `app.invoke_navigate(k)` |
| 主窗 | `ui/main.slint` | 删 `rom-tools-open / rom-tools-tab / rom-tools-advanced` 三个属性与 `if root.rom-tools-open : Rectangle { … RomToolsDialog {…} }` 覆盖层；`export { RomToolsDialog }` / `export { ImageToolsDialog }` 供 Rust 建窗；`go-to("RomTools")` 改 `ActionBridge.show-rom-tools()` |
| 工作台菜单 | `ui/Workbench.slint` | `rom-items` 追加分组「── 镜像与 ROM 工具 ──」+ 6 项；`run-menu` 加 6 个分支 `ActionBridge.show-image-tools("avb-info|avb-sign|image-ls|xiaomi-ota|oplus-rom|scatter-xml")`（前 5 项仍经 page-key→navigate("RomTools")→独立窗口） |
| ActionBridge | `ui/action.slint` | 新增 `show-rom-tools()`、`show-image-tools(string)`、`image-tool`、`it-busy`、`it-avb-file / it-sign-image / it-sign-key / it-sign-partition / it-ls-file / it-ls-dir / it-ota-codename / it-ota-version / it-ota-android / it-rom-query / it-scatter-file`、`pick-image-tool-file(string)` |
| main.rs | `src/main.rs` | 新增 `sync_theme_globals(&Theme, &Theme)`（`show_root_dialog_window` 改为调用它，删除重复 7 行）；新增 `show_rom_tools_dialog_window` / `show_image_tools_dialog_window`；两窗创建 + 接线在 root dialog 块之后；debug 预览 `KUN_UI_ROM_TOOLS` 改调 `rom_tools_dialog.set_active_tab / set_advanced_open` + `show_rom_tools_dialog_window`，新增 `KUN_UI_IMAGE_TOOLS=<key>`；`centering_uses_physical_positions_only` 的窗口清单加 `root (468,640) / rom_tools (620,456) / image_tools (560,600)` |

### C. 契约测试

- `tests/rom_tools_contract.rs`：改为断言独立 Window（`inherits Window`、title/icon/close-dialog、preferred-height 456↔512、不再有 `rom-tools-open` / 内嵌 `RomToolsDialog {`）、main.slint `show-rom-tools()`、main.rs `RomToolsDialog::new()` / `on_show_rom_tools` / `on_close_dialog` / `on_navigate` / 小窗 `on_run` / `center_window_before_show(… (620.0, 456.0) …)`；`super_image_build_is_off_ui_thread_and_keeps_confirmation_gate` 继续成立（后台分支现在落在小窗自己的 `on_run`）。
- `tests/menu_contract.rs`：`RomTools` 例外从「主窗内覆盖层」改为「独立窗口 `ActionBridge.show-rom-tools()` + `export { RomToolsDialog }`」。
- 新增 `tests/image_tools_dialog_contract.rs`（2 条）：① 不是卡片（`AndroidToolsPage` 无 `show-image-tools` / 无 AVB / 镜像浏览字样），是 `inherits Window` 独立小窗，6 个页签 + 6 条真实 `cli …` 命令 + 5 个 `pick-image-tool-file(kind)`，Workbench `rom-items` 分组与 6 个 `show-image-tools(...)` 分支；② Rust 侧 `ImageToolsDialog::new()` / `on_show_image_tools` / `on_close_dialog` / `on_pick_image_tool_file`（5 个 setter）/ 小窗 `on_run` 的 `thread::spawn` + `invoke_from_event_loop` + `it-busy` 置位与解除 / `(560.0, 600.0), WindowFrame::Fixed` / 主题同步。

### D. 测试证据（2027-01-01，MSYS2 PATH 下 `cargo test -p kun-ui --offline`）

- kun-ui：24 个测试目标全绿（0 failed）—— unit 142 passed / 3 ignored；`image_tools_dialog_contract` 2、`rom_tools_contract` 3、`menu_contract` 8、`root_dialog_contract` 3、`compliance` 4、`dialog_contract` 4、`dialog_pages_contract` 7、`ui_text_contract` 2、`user_feedback_contract` 23 等。
- 文档：`src/beta-1.0/THIRD_PARTY-NOTICES-COPIED-CODE.md` 新增 §4（与 rust2 §4 同源的来源 / 使用位置表）。

### E. 独立窗口截图验收（2027-01-01，debug 预览钩子）

- 给 `KUN_UI_SNAPSHOT` 的抓图逻辑新增 `KUN_UI_SNAPSHOT_WINDOW=image|rom`：默认抓主窗（原行为），`image` 抓
  `image_tools_dialog.window()`，`rom` 抓 `rom_tools_dialog.window()`；配合 `KUN_UI_IMAGE_TOOLS=<key>` /
  `KUN_UI_ROM_TOOLS=1`（+`KUN_UI_ROM_TAB` / `KUN_UI_ROM_ADVANCED`）即可在无桌面环境验收两个新窗口排版。
- 已跑 9 张快照并逐张核对：镜像工具小窗 560×600 —— 浅色 avb-info（1 字段）/ avb-sign（3 字段）/ image-ls（2 字段）/
  oplus-rom / scatter-xml，深色 xiaomi-ota（3 字段，深浅色同步正确）；ROM 工具箱 620×456 —— Meta 浅色 / OFP 深色，
  展开高级选项 620×512（窗口随 `advanced-open` 长高）。ImageToolsDialog 的参数区高度按字段数 94 / 152 / 210 px 自适应，
  少字段工具把多余空间让给结果区。
- 快照产物：`E:\flashtool\tmp\ui_shots_20270101\*.png`（脚本 `shoot.ps1` 同目录）。

### F. 「Payload 提取」「Super 合并」→ 独立窗口并真正可用（2027-01-01，同日追加）

> 用户口径：「payload 提取也改成这样（和一键 ROOT 同款窗口）而且现在这个功能无法使用，合并 super 也无法使用」。

**两个功能之前为什么不可用**

- 旧 `ui/pages/PayloadPage.slint` 里的分区勾选框是写死的（`sel-boot / sel-vendor-boot / sel-dtbo / sel-recovery` … 6 个），而 CLI `storage payload` 只回分区数量（`partitions`）没有明细，UI 无法按真实清单提取 → 功能形同虚设；
- 「Super 合并」两处入口（工作台「ROM功能 → Super 合并」、安卓工具箱卡片）实际都只跳到 ROM 工具箱的 Meta Super 页签（那里没有 Super 合并）；安卓工具箱页内旧 `ToolDialog` 只会拼 `--dry-run`、没有目录选择、也不会真正写出 `super.img`。

**CLI 改动**

- `crates/kun-cli/src/mtk_storage.rs`：`storage payload` 的 `payload` 事件在保留 `partitions`（分区数量，兼容旧调用方）的同时，新增 `manifestSize` 与 `list: [{name, size, dataBytes, operations}]`（每个分区的名称 / 展开后大小 / REPLACE 数据字节 / 操作段数）。
- 新增黑盒测试 `crates/kun-cli/tests/payload_cli.rs`（2 条）：手工构造 CrAU payload（boot 8192 / vendor_boot 4096 / dtbo 8192 = ZERO + REPLACE / system 64 MB），断言 `list` 明细、`manifestSize`、`partitions` 数量。

**UI（都改成独立顶层 Window，与 RootDialog 同款：`inherits Window` + `icon: assets/logo.png` + 标题栏 + 底栏互跳）**

| 文件 | 改动 |
|---|---|
| `ui/PayloadDialog.slint`（新增） | 640×670 固定，标题「KunClient · Payload 提取」。payload.bin 路径（「选择…」/「解析清单」）→ 分区清单卡片（`for part[i] in ActionBridge.payload-parts : PartRow`，整行可点勾选、名称 / 大小 / 「N 段操作」，右上「全选 / 全不选」，底部「已选 3 / 4 个分区 · 合计 64.01 MB」）→ 输出目录（「选择…」/「打开」）→ 「全部提取」「提取选中分区」→ 可滚动运行输出 + 状态点 → 底栏 `其它工具`：Super 合并 / ROM 工具箱 + 打开目录后「关闭」 |
| `ui/SuperMergeDialog.slint`（新增） | 620×520，展开「高级选项」长高到 580（`preferred-height: sm-advanced-open ? 580px : 520px`）。固件目录（「选择…」→ `sys pick-dir`）→ 高级选项（配置文件 / 输出文件 两列）→ 说明条 → 「预演计划」（`--dry-run`）/「生成 super.img」（`--yes`）→ 中文报告区 → 底栏 Payload 提取 / ROM 工具箱 |
| `ui/action.slint` | 新增 `struct PayloadPart { name, size, detail, selected }`；`show-payload()`、`payload-file / payload-out / payload-busy / payload-parsed / payload-parts / payload-part-count / payload-selected / payload-summary`、`pick-payload-file()`、`pick-payload-output()`、`payload-open-output()`、`payload-parse()`、`payload-toggle(int)`、`payload-select-all(bool)`、`payload-extract(bool)`、`show-super-merge()`、`sm-busy` |
| `ui/main.slint` | 删除 `import { PayloadPage }` 与 `current-page == "Payload"` 分支；`export { ActionBridge, PayloadPart }`、`export { PayloadDialog }` / `export { SuperMergeDialog }`；`go-to(k)` 的 `Payload` / `SuperMerge` 改为 `ActionBridge.show-payload()` / `show-super-merge()` |
| `ui/RomToolsDialog.slint` | 底栏三个 QuickLink：`Payload 提取` → `navigate("Payload")`、`Super 合并` → `navigate("SuperMerge")`、`安卓工具箱` → `navigate("AndroidTools")` |
| `ui/Workbench.slint` | `page-key` 只把「ROM 工具箱 / Meta Super 合成 / OFP / OPS 解包」归到 `"RomTools"`；`run-menu` 在一键 ROOT 之后新增 `Payload 提取` / `Super 合并` 两个分支直接开小窗 |
| `ui/pages/AndroidToolsPage.slint` | 删掉旧 Super `ToolDialog`（`show-super` / `super-dir`）；Super 合并卡改为 `navigate("SuperMerge")`（tag「独立窗口」）；新增 Payload 提取卡（`navigate("Payload")`，tag「CrAU / payload」） |
| `ui/pages/PayloadPage.slint` | 保留文件（未跟踪文件，防误删），顶部注明「已停用（2027-01-01）… 已由 PayloadDialog.slint 取代」 |

**Rust 侧（`src/main.rs` + 新模块 `src/storage_tools_ui.rs`）**

- `storage_tools_ui.rs`（新增，7 条单测）：`parse_payload_manifest(stdout) -> Option<PayloadManifest>`（读 `payload.list`，缺失返回 `None`）、`payload_manifest_text`、`payload_extract_result` / `payload_extract_text`、`payload_extract_command(file, out, names)`（names 空 = 不带 `--partitions`；非空 = `--partitions "a,b"`；一律带 `--yes`）、`cli_error_message`（取 `error.data.message`）、`PayloadSelection`（`install / clear / toggle / set_all / selected_names / selected_bytes / summary()`，已选 3 / 4 个分区 · 合计 64.01 MB）、`payload_detail_text`、`super_merge_report`（`superMerge [+ superMergeDone]` → 中文报告：模式 / super_def / 输出文件 / 块设备大小 / 写入总量 / 元数据槽位 / 版本 / 来源 / 分区列表 / 「预演完成（未写盘）…」或「已写出 super.img：…」）。
- `main.rs`：新增 `static PAYLOAD_SELECTION: OnceLock<Mutex<PayloadSelection>>`、`sync_payload_dialog_model(&ActionBridge)`（UI 线程把勾选状态投影成 `VecModel<PayloadPart>`）；`show_payload_dialog_window`（640×670 Fixed 居中）、`show_super_merge_dialog_window`（620×520 Resizable 居中）、`handle_rom_window_navigate`（三个固件小窗底栏互跳统一入口：先 hide 三个再开目标小窗，其它 key 走 `set_current_page + invoke_navigate`）。
- `payload_dialog` 接线（全部挂在小窗自己的 `ActionBridge` global 上）：`on_pick_payload_file`（`choose_system_path("file", … "payload 固件 (*.bin)|*.bin|所有文件 (*.*)|*.*")`）、`on_pick_payload_output`（`choose_system_path("dir", …)`）、`on_payload_open_output`（**「打开」按钮**：独立 Window 的 global 是另一份、没有通用 `on_run`，所以专门加了这个回调 → `dispatch_action("sys open-dir \"…\"")` + `[Payload]` 日志，不动解析摘要）、`on_payload_parse`（后台线程 `cli storage payload --file "…"` → `parse_payload_manifest` → `sel.install(parts)` → `invoke_from_event_loop` 回写 `payload-parsed / busy / status「解析完成 · N 个分区」/ output`）、`on_payload_toggle`、`on_payload_select_all`、`on_payload_extract(move |all| …)`（后台线程 `payload_extract_command` → 成功 `payload_extract_result` →「完成 · 写出 N 个镜像」+ 文件说明；失败「失败」+ `cli_error_message`）。
- `super_merge_dialog` 接线：小窗 `on_run` 里 `cmd.starts_with("cli storage super-merge")` → 后台线程 `dispatch_action`，预演判定用 `cmd.ends_with(" --dry-run")`（不用 `split_whitespace` 含 `--dry-run`，免得目录名里带这两个词误判）→ 成功 `super_merge_report` →「预演完成（未写盘）」/「完成 · 已写出 super.img」；其它命令（`sys pick-dir …`）同步派发并回写本窗 `status / output`；`sm-busy` 防重入。
- debug 预览钩子：`KUN_UI_PAYLOAD=1`（`KUN_UI_PAYLOAD_FILE` / `OUT` 跑真实 `cli storage payload` 解析并勾选；`KUN_UI_PAYLOAD_UNCHECK=1` 取消 dtbo）、`KUN_UI_SUPER_MERGE=1`（`KUN_UI_SM_DIR` 跑真实 `cli storage super-merge --dry-run` 填报告；`KUN_UI_SM_ADVANCED=1` 展开高级选项）；`KUN_UI_SNAPSHOT_WINDOW` 新增 `payload` / `super`；`centering_uses_physical_positions_only` 窗口清单加 `payload (640.0, 670.0)`、`super_merge (620.0, 520.0)`（十个独立窗口）。

**测试证据（2027-01-01，MSYS2 PATH）**

- `cargo test -p kun-ui --offline`：全绿 —— bin 149 passed / 3 ignored（含 `storage_tools_ui` 7 条、centering 1 条）；24 个集成目标全过，其中新增 `tests/payload_dialog_contract.rs` 4 条（`payload_and_super_merge_are_independent_windows` / `payload_window_is_wired_to_real_storage_commands` / `super_merge_window_is_wired_to_real_super_merge_command` / `payload_selection_and_report_helpers_exist`）；`rom_tools_contract` / `menu_contract` / `image_tools_dialog_contract` 等旧契约全部保持通过。
- `cargo test -p kun-cli --offline --test payload_cli`：2 passed。
- `cargo build -p kun-ui --offline`：成功，29 warnings（与基线一致）；`target\debug\kun-ui.exe` 2027-01-01 10:44 重建。
- 真实 CLI 端到端（夹具 `E:\flashtool\tmp\payload_sm_fixture\`，用新 `kunclient-cli.exe`）：
  - `storage payload-extract --file payload.bin --out out_sel --partitions "boot,dtbo" --yes` → `payloadExtract{files:["boot.img","dtbo.img"]}`；`boot.img` 8192 B 全 0x5A；`dtbo.img` 8192 B = 前 4096 B 全 0（ZERO 段）+ 后 4096 B 全 0x3C（REPLACE 段）✓
  - `storage payload-extract --file payload.bin --out out_all --yes` → 3 个分区正确写出；夹具里 `system` 的操作段是「4096 B 数据声明展开 64 MB」，CLI 报 `system: 数据长度不足 4096 < 67108864`（夹具本身是只为解析清单造的合成数据，不是产品缺陷；真实 payload 的 REPLACE 数据长度与展开长度一致）
  - `storage super-merge --dir super_pkg --out …\out_super\super.img --yes` → `superMergeDone{bytes:4194304, partitions:2}`，`super.img` 4194304 B ✓

**截图验收（2027-01-01，脚本 `shoot_new.ps1`，7 张已逐张 Read 核对无溢出）**

- `payload_light.png`（640×670，真实解析 4 分区 + 勾选 + 「解析完成 · 4 个分区」）、`payload_mixed_dark.png`（深色，取消 dtbo → 空勾选框 + 「已选 3 / 4 个分区 · 合计 64.01 MB」）、`payload_empty_light.png`（空态：占位提示、两个提取按钮禁用褪色）
- `super_light.png`（620×520，真实欧加散包 dry-run 报告：模式 / super_def / 输出 / 元数据来源「按 super_def 现场生成」/ 分区列表 / 「预演完成（未写盘）」）、`super_advanced_dark.png`（620×580，高级选项两列 + 报告）、`super_empty_light.png`（空态提示）
- `android_tools_cards_light.png`（AndroidTools 页：「Super 合并」卡 tag「独立窗口」，其下为「Payload 提取」卡）

### G. 「我要这些功能都能用」：字库牌子接进 1.0.18 界面 + 全功能真命令核验 + 1.0.18 单文件发布包（2027-01-01 下午）

> 用户口径：「我需要这些功能都能用」。上一轮把库 / CLI / 独立窗口都搬进了 `beta-1.0`，但逐项走真实命令核验时发现**两处「落地了却没接到界面」**的缺口（同 §七 在 rust2 做过、§八 移植时漏掉的部分）：
> ① `edl chip-info` 已经输出 `brandTitle`，但 `edl_job::parse_device_readout` 没读它、工作台 EDL 信息网格也没有「字库」格 —— 界面上根本看不到「三星 Samsung」这种字库牌子；
> ② `edl_bridge::find_programmer` 没有走 MiUfsProbe 同口径的 `storage_brand::find_programmer_in_directory`（`prog_firehose_lite` → `*devprg*` → 其它）。
> 另外 1.0.18 此前只出了 debug 版，`dist-single` 还停在 1.0.17 —— 用户实际运行的单文件 exe 里没有这些功能。

**① 字库牌子（MiUfsProbe 同口径）接进界面**

| 文件 | 改动 |
|---|---|
| `crates/kun-ui/src/edl_job.rs` | `parse_device_readout` 新增 `brand_title = str_field(data, "brandTitle")`；`storage_model` 非空时**优先取 brandTitle**（如「三星 Samsung」），为空才退回 `vendor product` / `type`。新增单测 `chip_info_brand_title_fills_storage_cell`（有 brandTitle / 空串退回 vendor+product） |
| `crates/kun-ui/ui/Workbench.slint` | EDL 信息网格新增 `InfoCell { key: "字库"; value: DeviceBridge.storage-model; horizontal-stretch: 1; }`，放在**第二行**（用户名 / 角色 / 视窗 之后）。第一版放在第一行挤成 5 格，实测品牌/容量/字库全被截成省略号（`O…` / `128.0…` / `三星 Sam…`），改到第二行后两行各 4 格，全部完整显示 |
| `crates/kun-ui/src/edl_bridge.rs` | `find_programmer`：多镜像 XML 清单之后、通用递归兜底之前，先调 `kun_edl::storage_brand::find_programmer_in_directory(dir)`（`images*` 子目录 + ProgrammerPattern + rank），保证「字库牌子」挑的引导与 MiUfsProbe 一致。beta 原有「非 9008 串口一律过滤」的语义与 `edl_readback_port_contract` 断言保持不变 |
| `crates/kun-ui/src/main.rs` | debug 预览钩子 `KUN_UI_EDL_DEMO=1`：合成 device 快照 + chip-info `result`，**走真实的 `edl_job::apply_device_event` → `parse_device_readout` → `DeviceBridge.storage-model`** 填界面（仅 debug） |
| `crates/kun-ui/tests/storage_brand_ui_contract.rs`（新增 4 条） | edl_job 读 brandTitle 且优先、Workbench「字库」格存在且在第二行、find_programmer 顺序「XML → MiUfsProbe → 兜底」、kun-cli `chip-info` 仍输出 `brandTitle` |

截图（脚本 `shoot_edl.ps1`，`KUN_UI_EDL_DEMO=1 KUN_UI_SHOT=1`）：
`edl_brand_light.png` / `edl_brand_dark.png`（920×590）—— EDL 信息网格第一行 品牌 OPLUS / 芯片 SM8650 (Snapdragon 8 Gen 3) / CPUID 5678 / 储存空间 128.00 GB，第二行 用户名 / 角色 / 视窗 / **字库 三星 Samsung**，深浅色都完整无截断。

**② 全功能真命令核验（用 debug `kunclient-cli.exe` + 夹具，全部实际执行）**

| 功能 | 真实命令 | 结果 |
|---|---|---|
| AVB 签名 → AVB 信息 | `tools avb-hash-footer --image boot.img --key test_key.pem --partition boot`（openssl 新生成 2048 位 PKCS#8 测试密钥）→ `tools avb-info --file boot.img.avb` | 写出 `boot.img.avb`；avb-info 解出 `SHA256_RSA2048` + hashDescriptors ✓ 闭环 |
| 欧加 ROM 直链 | `tools oplus-rom --search 一加13` | `deviceCount:318`，返回一加13 版本列表与真实直链 ✓（离线目录） |
| 小米 OTA | `tools xiaomi-ota --codename beryl --version OS3.0.305.0.WOQCNXM --android 16` | 返回 `https://ultimateota.d.miui.com/OS3.0.305.0.WOQCNXM/beryl-ota_full-…zip?t=…&s=…` ✓（接口本身只对已发布过的「机型+版本+Android」组合返回 ROM；乱填版本时是「未找到可用 ROM」而非报错） |
| scatter 转 XML | `mtk scatter-xml --file scatter.txt`（三行分区夹具） | 写出 `rawprogram.xml` ✓ |
| Meta Super 合成 | `storage rom-scan --dir super_pkg` → `storage rom-build --dir super_pkg --out …\meta_out\super.img --dry-run` → `--yes` | 扫描通过（`romScan`）；预检出 `romPlan`（deviceSize 4194304 / 2 分区）+ log「预检通过：2 个分区将写入 4194304 字节的 raw super.img（未写盘）」；`--yes` 真实写出 `super.img` ✓ |
| Payload 提取 | `storage payload --file payload.bin` → `payload-extract --partitions "boot,dtbo" --yes`（另测 `--partitions "nope"` / 无 `--yes`） | list 明细 4 分区；提取出 boot/dtbo 字节模式正确；未知分区报 `payload 里没有分区: nope`；无 `--yes` 报 `confirm` 闸门 ✓ |
| Super 合并 | `storage super-merge --dir super_pkg --dry-run` / `--out …\super.img --yes` | dry-run 报告完整；`superMergeDone{bytes:4194304, partitions:2}` ✓ |
| OFP 解包 | `storage ofp --file boot.img --list`（错误路径） | 结构化 `error{kind:"parse"}` ✓（真实 OFP 由 kun-storage 单测的合成 OFP 覆盖） |
| 字库牌子 | `edl_job` 单测 + `storage_brand` 6 条单测 + UI 快照 | brandTitle → 「字库」格「三星 Samsung」 ✓ |
| image-ls | 非镜像输入报错路径 ✓；ext4/erofs 由 kun-storage `imagefs` 3 条合成镜像单测覆盖 | ✓ |

**③ 1.0.18 单文件发布包（`build-single-beta.ps1`）**

- 产物：`E:\flashtool\src\beta-1.0\dist-single\KunClient-1.0.18.exe`（37,684,622 字节 ≈ 35.94 MB），`KunClient-1.0.18-SHA256.txt`：`f551ea4dd303ece9e7da6e3f1a3f5ecfab38f0b7dd743ff89240871c98b7ee34`
- 流程：资源 ZIP（61 项 / 27,567,990 B，sha256 `8092af81…`）→ `cargo build --locked --release -p kun-ui`（fat LTO，约 8 分钟）→ strip → UPX（30,976,512 → 10,116,608 B）→ 追加资源 ZIP + `KCEMBED1` 尾部索引 → 隔离 `KUN_STATE_ROOT` 冒烟：`--version` = `1.0.18` ✓、GUI 启动 10 秒未崩 ✓、随包工具展开 63 个文件 ✓
- 发布版 busybox 实测（隔离状态目录）：`tools oplus-rom --search 一加13` ✓、`storage payload --file payload.bin`（含 `list` 明细）✓、`storage super-merge --dir super_pkg --dry-run` ✓、`tools avb-info --file boot.img.avb` ✓

**④ 测试证据（2027-01-01 下午，MSYS2 PATH）**

- `cargo test -p kun-ui --offline`：全绿 —— 25 个测试目标；bin 150 passed / 3 ignored；新增 `storage_brand_ui_contract` 4 passed；`payload_dialog_contract` 4 / `rom_tools_contract` 3 / `image_tools_dialog_contract` 2 / `menu_contract` 8 / `edl_readback_port_contract` 4 等全过。
- `cargo test -p kun-cli --offline --test payload_cli`：2 passed；`cargo test -p kun-edl --offline storage_brand`：6 passed。
- `cargo build -p kun-ui --offline`：debug 重建于 11:04（含字库格与 `KUN_UI_EDL_DEMO`）。



### H. 「类似安卓工具箱这种界面全部删除」：AndroidToolsPage 卡片网格页整页移除（2027-01-01 中午）

> 用户截图 1.0.18 的「安卓工具箱」整页（ToolCard 卡片网格 + 「打开 ›」），要求「类似于这种的界面全部删除，全部查一遍」。此前口径：「我不要你做卡片，做成一键 ROOT 那种窗口」；范围仍是 `beta-1.0`（1.0.18）。

**① 全项目排查结论（beta-1.0，`crates/kun-ui/ui/` 共 42 个 .slint）**

- 属于「卡片式工具入口网格」（`component ToolCard`、`glyph + 名称 + 简介 + 「打开 ›」`）的界面**只有 `pages/AndroidToolsPage.slint` 这一处**；
- 其它旧功能页（AppManagerPage / LogsPage / FeedbackPage / CloudDriverPage 等）是表单 / 列表 / 日志页，不是这种卡片网格；独立小窗（RootDialog、MirrorDialog、PayloadDialog、SuperMergeDialog、RomToolsDialog、ImageToolsDialog）是「一键 ROOT 同款」顶层 Window，不属于此类；
- 同款页面在 `src/rust2`（4.0.0）也存在（`rust2\crates\kun-ui\ui\pages\AndroidToolsPage.slint` + main.slint 路由），按「这些都给 1.0.18 项目做」的范围本次**未改 4.0.0**。

**② 删除与引用清理（beta-1.0）**

| 位置 | 处理 |
|---|---|
| `crates/kun-ui/ui/pages/AndroidToolsPage.slint`（13,808 B） | **已删除**（含 ToolCard、ToolDialog、13 个工具卡片）；原文件备份在 `E:\flashtool\tmp\removed_android_tools_20270101\AndroidToolsPage.slint.bak` |
| `ui/main.slint` | 删 `import { AndroidToolsPage }` 与 `if root.current-page == "AndroidTools" : AndroidToolsPage { … }` 路由分支；相关注释同步 |
| `ui/RomToolsDialog.slint` | 底栏删掉 `QuickLink { label: "安卓工具箱"; … }`，只保留「其它工具：Payload 提取 / Super 合并」+ 关闭 |
| `src/plain_text.rs` | 删 `"AndroidTools" => "安卓工具箱"` 页面名映射 |
| `src/main.rs` / `ui/action.slint` / `ImageToolsDialog.slint` / `PayloadDialog.slint` / `SuperMergeDialog.slint` | 把「入口在工作台与安卓工具箱卡片」等注释改为「安卓工具箱卡片页已删除」，无逻辑变更 |
| `tests/image_tools_dialog_contract.rs` | 原来读 `AndroidToolsPage.slint` 断言「没有镜像工具卡片」→ 改为断言文件不存在、main.slint 不再引用 / 不再有 AndroidTools 路由 |
| `tests/payload_dialog_contract.rs` | 去掉 AndroidToolsPage 卡片断言；改为断言文件不存在、main 不引用、RomToolsDialog 无「安卓工具箱 / AndroidTools」链接 |
| `tests/rom_tools_contract.rs` | `navigate(k) => { root.go-to(k); }` 计数由 ≥2 改为 ==1（只剩工作台入口）；去掉 AndroidToolsPage 断言与 `root.navigate("AndroidTools")`；新增 RomToolsDialog 不含 AndroidTools 的断言 |
| `tests/android_tools_page_removed_contract.rs`（新增，2 条） | ① 页面文件已删 + 遍历 ui/ 全部 .slint 断言无 `ToolCard` / `打开 ›` / `AndroidToolsPage` / AndroidTools 路由；main.slint / RomToolsDialog / plain_text.rs 同步无残留；② 删页后各工具仍从工作台菜单打开一键 ROOT 同款独立小窗（一键 ROOT / 投屏 / Payload / Super / ROM 工具箱 / 镜像与 ROM 工具 6 项），6 个 Window 组件仍存在 |

**③ 入口变化（如实记录）**

- 工作台菜单（快捷操作 / 高级功能 / ROM功能）→ 独立小窗的入口**不变**：一键 ROOT、快捷投屏、Payload 提取、Super 合并、ROM 工具箱 / Meta Super 合成 / OFP·OPS 解包、AVB 信息 / AVB 签名 / 镜像浏览 / 小米 OTA 查询 / 欧加 ROM 直链 / scatter 转 XML。
- 原先**只能从安卓工具箱卡片进**的旧内嵌子页，现在界面上没有入口了（文件保留、未删）：CommandConsolePage（命令行）、AppManagerPage（APK 管理）、FileTransferPage（文件传输）、VisualFlashPage（GPT 分区）、CloudDriverPage（云端驱动）；LogsPage 仍可从 高级功能 → 刷机记录 进入。
- DeviceHomePage / ScreenMirrorPage / EdlFlashPage / FastbootFlashPage / RecoveryFlashPage / BatchFlashPage / OnePlusFlashPage / XiaomiFastbootPage / PayloadPage 在这次删除前就已无任何入口（遗留旧页，未动）。

**④ 测试 / 截图 / 发布包**

- `cargo test -p kun-ui --offline`：全绿 —— bin 150 passed / 3 ignored；26 个集成目标全过（新增 `android_tools_page_removed_contract` 2 passed；`payload_dialog_contract` 4 / `rom_tools_contract` 3 / `image_tools_dialog_contract` 2 / `storage_brand_ui_contract` 4 等同步通过）。
- `cargo build -p kun-ui --offline`：debug 成功（28 warnings）；重拍 `rom_meta_light.png` / `rom_ofp_dark.png` / `rom_meta_advanced.png`：底栏只剩「其它工具  Payload 提取  Super 合并」+ 关闭，排版正常；`edl_brand_light.png` / `edl_brand_dark.png` 重拍正常（542800 px）；`android_tools_cards_light.png` 与 `shoot_new.ps1` 里的 AndroidTools 截图项已删。
- 1.0.18 单文件发布版重新打包：`cargo build --locked --release` 成功（11m34s，28 warnings）；因用户当时正运行旧 `KunClient-1.0.18.exe`（进程 14384，11:31 启动）导致脚本 `Copy-Item` 失败，把旧 exe 改名为 `dist-single\KunClient-1.0.18-prev.exe` 后，用同次 release 产物 + `kun-ui-1.0.18-2152-bundle.zip`（27,900,932 B）手工完成 strip → UPX（30,729,728 → 10,066,944 B）→ 追加资源 ZIP + `KCEMBED1` 尾部索引。
- 新产物：`E:\flashtool\src\beta-1.0\dist-single\KunClient-1.0.18.exe` **37,967,900 字节**，sha256 `05951cf74a7b8f24a269450d11ff5e4a0c0d733be45b749d5dbdf900ae5ef5bd`（`KunClient-1.0.18-SHA256.txt` 已更新）；脱环境冒烟：`--version` 1.0.18 ✓、GUI 10 秒未崩 ✓、随包工具展开 75 个文件 ✓。构建日志 `E:\flashtool\tmp\build_single_1.0.18_2.log`。

### I. 卡片页删除后 7 个失去入口的工具重新放进顶部菜单栏（2027-01-01 中午）

> 用户对 §H 遗留问题的指示：「你把这些对应重新放进顶部菜单栏不就行了」。做法：把原来只能从「安卓工具箱」卡片进的 7 个工具塞回顶部下拉菜单，不再恢复卡片页。

**① 顶部「辅助功能」菜单（Workbench.slint `aux-items`）扩成两组**

- `── 安卓常用 ──`：`命令行`、`APK 管理`、`文件传输`、`GPT 分区`、`日志诊断`、`云端驱动`、`固件校验`（共 7 项，对应被删卡片）。
- `── 检测与设备 ──`：原有 6 项不变（设备管理器 / 检测 ADB 设备 / 检测 Fastboot 设备 / ADB / Fastboot 直连 / EDL 串口枚举 / 呼叫机主）。
- 其余被删卡片对应的功能原本就在菜单里：投屏 → 快捷操作「快捷投屏」；Super 合并 / OFP·OPS 解包 / Payload 提取 / ROM 工具箱 → ROM功能菜单；OCDT 生成 → 快捷操作「生成 OCDT」。

**② 菜单映射**

| 菜单项 | page-key() 返回 | 去向 |
|---|---|---|
| 命令行 | `CommandConsole` | 旧子页 CommandConsolePage（main.slint 路由原样保留） |
| APK 管理 | `AppManager` | AppManagerPage |
| 文件传输 | `FileTransfer` | FileTransferPage |
| GPT 分区 | `VisualFlash` | VisualFlashPage（可视化分区 / GPT） |
| 日志诊断 | `Logs` | LogsPage（与「刷机记录」同页） |
| 云端驱动 | `CloudDriver` | CloudDriverPage（`app.on_navigate` 里 CloudDriver 自动刷新清单的回调保留） |
| 固件校验 | menu-command → `m:verify-firmware` | Rust `handle_menu_action` 新分支 `verify-firmware` |

固件校验实现（`main.rs`）：原生文件选择框（`choose_system_path("file", "选择要校验的固件/镜像文件", "固件与镜像 (*.img;*.bin;*.zip;*.ofp;*.ops;*.ozip;*.pac;*.tar;*.md5)|…|所有文件 (*.*)|*.*")`）→ 1 MiB 缓冲流式 `sha2::Sha256` 算整文件哈希 → `ui_sink().log("固件校验 <文件名>（大小）：SHA-256 <hex>", 1)` 写进操作日志，同时状态/输出给出 `路径 / 大小 / SHA-256`。本地文件校验不碰设备：已加入 `requires_subscription` 放行名单（`… | "call-owner" | "verify-firmware"`），并在 `should_record_ui_command` 排除（不写刷机记录）；`plain_text` 操作名表新增 `("m:verify-firmware", "固件校验（SHA-256）")`。

**③ 契约测试与验证**

- `tests/android_tools_page_removed_contract.rs` 新增第 3 条 `orphaned_cards_are_restored_to_top_menus`：辅助功能 `── 安卓常用 ──` 含 7 项 + 原 6 项不丢；page-key 6 条映射与 main.slint 页面挂载；固件校验菜单命令 / Rust 分支 / `Sha256::new()` / 文件框 / 操作名 / 订阅放行 / 不进刷机记录。
- `menu_contract` 8 条全过（新菜单项全部能被 `page-key` 或 `menu-command` 解析；`m:verify-firmware` 在 `handle_menu_action` 有分支；page-key 的 6 个路由都在 main.slint 挂载）；`dialog_pages_contract` 订阅闸门 4 条仍过；`cargo test -p kun-ui --offline` 全绿（bin 150 passed / 3 ignored，26 个集成目标全过，27 个 ok 行）。
- 1.0.18 单文件重新打包（`build-single-beta.ps1` 全流程 BUILD_SINGLE_DONE，日志 `E:\flashtool\tmp\build_single_1.0.18_4.log`）：release 30,691,328 → UPX 10,059,776 → 追加资源 ZIP（27,902,151 B）+ 索引 → **37,961,951 字节**；sha256 `232a86a4fb92a88c35394e25b91998227cc8e5ecf421c1b5a507dd6882bbbbf2`；冒烟 `--version` 1.0.18 ✓ / GUI 10 秒未崩 ✓ / 随包工具 75 文件 ✓。
- `dist-single\KunClient-1.0.18-prev.exe` 是用户当时正在运行的旧版（12:01 打包时被占用改的名），关掉旧窗口后可直接删；新 exe 在原路径 `dist-single\KunClient-1.0.18.exe`。

### J. 顶部菜单栏去重（2027-01-01 下午）

> 用户对 §I 的反馈：「顶部菜单栏有很多重复的功能你删删掉」。原则：**每个能力只留一个入口**（不是把功能删没），同能力的多个入口/sub-view 收口到一次。

**① 删掉的 10 个重复菜单项**

| 菜单 | 删除项 | 为什么是重复 | 保留的唯一入口 |
|---|---|---|---|
| 快捷操作 quick-items | MI 助手恢复出厂 | 和高通功能「恢复出厂」都是恢复出厂（前者 fastboot -w，后者 EDL factory-reset） | 高级功能 → 恢复出厂 |
| 快捷操作 quick-items | ADB 切换文件传输 | 辅助功能已有整页「文件传输」（adb push/pull/install） | 辅助功能 → 文件传输 |
| 快捷操作 quick-items | 安装 APK 文件 | APK 管理页里已有「安装 APK（adb install -r）」；文件传输页也有批量安装 APK | 辅助功能 → APK 管理 |
| 高级功能 advanced-items | Firehose 重启到系统 / Recovery / FastbootD（3 项） | 与快捷操作「重启到系统 / Recovery / FastbootD」语义重复 | 快捷操作 → 重启到 …（仅保留「Firehose 重启」作 EDL 通用重启） |
| 辅助功能 aux-items | 日志诊断 | page-key 也是 `Logs`，与高级功能「刷机记录」同一个 LogsPage | 高级功能 → 刷机记录 |
| 辅助功能 aux-items | ADB / Fastboot 直连 | 辅助功能已有「命令行」页，自带 adb shell / fastboot / cmd 原样三种模式 | 辅助功能 → 命令行 |
| ROM功能 rom-items | Meta Super 合成、OFP / OPS 解包（2 项） | page-key 原来和「ROM 工具箱」一起映射到 `RomTools`，三项打开的是同一窗口同一默认页签；窗口内本就有这两个页签 | ROM功能 → ROM 工具箱（窗口内切页签） |

同步删掉的死代码：`quick-items` 里变空的 `── 解锁与清锁 ──` 分组标题；`page-key()` 的 `日志诊断 → Logs` 与三合一 RomTools 映射（改为只 `if (item == "ROM 工具箱") { return "RomTools"; }`）；`menu-command()` 里对应 6 条（`m:mi-factory-reset` / `m:adb-mtp` / `m:install-apk` / `m:edl-reboot-system` / `m:edl-reboot-recovery` / `m:edl-reboot-fastbootd`）；`run-menu()` 的 `ADB / Fastboot 直连` 分支；`is-dangerous()` 去掉 `MI 助手恢复出厂`。Rust 侧 `handle_menu_action` 的对应分支保留（不删能力，只删菜单入口；`open-console` 仍被「命令行（新窗口）」分支使用）。
备注：删「Firehose 重启到系统/Recovery/FastbootD」后，EDL 模式下的定向重启从菜单消失（快捷操作的重启在 9008 通道只做 `edl reset` 兜底，不指定 target）；需要的话可以从这里恢复菜单项（Rust 分支还在）。

**② 去重后各菜单现状**

- 快捷操作：重启设备 5 项 / 一键进 EDL 3 项 / Fastboot 工具 2 项（FB 切换插槽 A/B、FB 改机 getvar）/ ROOT·ADB 4 项（一键 ROOT、ROOT 开启 USB 调试、ROOT 开启高通基带端口、快捷投屏）/ 制作与生成 1 项（生成 OCDT）。
- 高级功能：数据维护 5 / 存储与分区 6 / 检测 3+「Firehose 重启」（字库牌子、读取设备信息 EDL、Firehose 重启）/ 记录与导出 4（刷机记录、快捷指令、导出分区表 CSV/TXT）。
- 辅助功能：安卓常用 6（命令行、APK 管理、文件传输、GPT 分区、云端驱动、固件校验）；检测与设备 5（设备管理器、检测 ADB 设备、检测 Fastboot 设备、EDL 串口枚举、呼叫机主）。
- ROM功能：ROM 工具箱、Payload 提取、Super 合并 + 镜像与 ROM 工具 6 项（AVB 信息/签名、镜像浏览、小米 OTA 查询、欧加 ROM 直链、scatter 转 XML）。
- MTK 10 项、设置 1 项未动。

**③ 契约测试**

- 新增 `crates/kun-ui/tests/menu_dedup_contract.rs`（4 条）：
  1. `removed_duplicates_are_gone_from_every_menu`：10 个被删项不在任何菜单数组里，且 11 条映射/分支残留字符串不在 Workbench.slint 里；
  2. `no_menu_label_appears_in_two_menu_arrays`：同一标签不得出现在两个菜单数组（或同一数组内重复）；
  3. `menu_targets_are_unique`：菜单里每个有 page-key / menu-command 映射的项，目标（页面名或 `m:` 命令）互不相同；
  4. `removed_entries_keep_their_capability_via_the_single_remaining_entry`：APK 管理页仍有「安装 APK」、文件传输页/Logs/CommandConsole 仍挂载、命令行页含 adb+fastboot、ROM 工具箱窗口页签「Meta Super 合成」「OFP 解包」仍在。
- 同步更新：`tests/android_tools_page_removed_contract.rs`（aux 列表减「日志诊断」与「ADB / Fastboot 直连」；page-key 映射循环去掉 Logs；RomTools needle 改为单条）；`tests/payload_dialog_contract.rs`（RomTools page-key 断言改为单条）。
- `cargo test -p kun-ui --offline` 全绿：bin 150 passed / 3 ignored；27 个集成目标全部 ok（新增 menu_dedup_contract 4 passed）。
- 1.0.18 单文件重新打包（`build-single-beta.ps1` 全流程 BUILD_SINGLE_DONE，日志 `E:\flashtool\tmp\build_single_1.0.18_5.log`）：release 30,685,696 → UPX 10,060,288 → 追加资源 ZIP（27,902,151 B）+ 索引 → **37,962,463 字节**；sha256 `af276211cb48d67109cef86699a956c5f06900f1e5cad09858f80b541bbfdccc`；脱环境冒烟：`--version` 1.0.18 ✓ / GUI 10 秒未崩 ✓ / 随包工具展开 75 文件 ✓。
