# 第三方代码与数据来源声明（Rust 版补充）

> 本文件补充 `THIRD_PARTY-NOTICES-RUST.md`（那个清单由 `cargo metadata` 生成，
> 只覆盖 crate 依赖）。本文件记录**被复制进源码的第三方数据/代码**——
> 这类内容不会出现在 `Cargo.lock` 里，但同样有署名与许可证义务。

---

## 1. 小米 `<sig>` 内置兼容签名

| 项 | 内容 |
|---|---|
| 来源项目 | **GeekFlashCore** — <https://gitee.com/geekflashtool/GeekFlashCore> |
| 来源文件 | `src/GeekFlashCore.Protocol.Qcom/Vendors/Xiaomi/XiaomiAuthentication.cs` |
| 来源符号 | `XiaomiAuthentication.BuiltInSignatures`（5 条 Base64 字符串） |
| 来源许可 | **AGPL-3.0**（该仓库 `LICENSE` 为 GNU Affero General Public License v3） |
| 使用位置 | `src/rust2/crates/kun-edl/src/xiaomi_sig.rs` 的 `BUILTIN_SIGNATURES` |
| 修改情况 | 仅转录字符串常量；解码逻辑为独立实现（见下「上游的两处字符修正」） |

### 为什么需要它

小米 / 红米的高通机型（Snapdragon 888 及更早）进入 Firehose 阶段后，设备会要求
先通过 `<sig>` 认证，否则回：

```
Only nop and sig tag can be recevied before authentication
```

（原文拼写即 `recevied`。）这是**设备侧强制要求**，不过认证就无法读分区表、
无法刷写。这 5 条签名是该协议的必要参数，不是可替换的实现细节 ——
没有它们，这批机型完全无法操作。

### 上游的两处字符修正

上游 `DecodeBuiltInSignature` 对索引 0 和索引 4 各做了一次字符串替换，
因为原始串有错。我们照搬了这两处修正：

| 索引 | 替换 | 替换前 | 替换后 |
|---|---|---|---|
| 0 | `ZblOHujB0/3/7` → `ZblOHuj0B3/7` | 345 字符，**不是合法 Base64**（345 % 4 = 1） | 344 字符 → 256 字节 |
| 4 | `NS9f5Cq3OPs4pQ==` → `NS9f5A==` | 352 字符 → 解出 **262 字节** | 344 字符 → 256 字节 |

不加这两处修正，解码结果长度不对，设备一定拒绝。
`xiaomi_sig.rs` 的测试 `index_zero_and_four_corrections_are_required`
把「修正必需」钉死。

### 许可义务与风险（⚠ 需要法务确认）

本项目客户端为 **GPL-3.0-only**，来源为 **AGPL-3.0**。已注意到的事实：

- GPLv3 §13 明确允许「与 AGPLv3 作品链接或结合成单一作品并分发」，
  但**结合后的作品须同时满足 AGPLv3 §13 的网络交互条款**。
- AGPLv3 §13 要求：若用户通过网络与该作品交互，须向其提供对应源码。
- 本项目**客户端**（kun-ui / kunclient-cli）是本地程序，不提供服务端交互；
  但同仓库的 `kun-server` 是网络服务 —— 它是**独立二进制**，不链接
  `kun-edl`，因此不构成同一个「结合作品」。

**以上是对许可证文本的阅读，不是法律意见。** 若本项目计划以商业方式分发，
或上游许可有变更，**建议在发布前请法务确认**；若不希望承担该风险，
替代方案是移除 `BUILTIN_SIGNATURES` 常量，改为要求用户自行提供签名
（功能仍可用，只是 888 及更早机型不再「插上就能过」）。

### 署名保留

AGPL-3.0 §5 要求修改后的源码保留显著声明。本文件 + `xiaomi_sig.rs`
模块头部的来源注释共同构成该声明。

---

## 2. 阅读参考但未复制代码的项目

以下项目在开发过程中被**阅读**用于确认协议行为与数据格式，**没有代码或数据被复制进本仓库**：

| 项目 | 许可 | 用途 |
|---|---|---|
| [YuKongA/Xiaomi-Update-Info](https://github.com/YuKongA/Xiaomi-Update-Info) | 见其仓库 | 小米 OTA 接口（`miotaV3.php`）的请求结构与加密方式 |
| [fiksofficial/lmsadwl](https://github.com/fiksofficial/lmsadwl) | 见其仓库 | 联想 LMSA 接口调研（**最终未采用**：必须用户登录） |
| [enigma550/LenovoMotoFirmwareDownloader](https://github.com/enigma550/LenovoMotoFirmwareDownloader) | 见其仓库 | 同上 |
| [Shomy/penumbra](https://github.com/Shomy/penumbra) | AGPL-3.0-or-later | MTK 存储层 / bootctrl / seccfg / SEJ / RPMB 的数据格式与模块划分思路（2026-12-12，对应 `kun-mtk/src/{storage,boot_control,crypto,exploit}.rs`）。**只参考思路与格式，不复制代码** —— 原因见下 |

### 为什么 penumbra 只参考不复制

penumbra 的 MTK 实现质量高（bootctrl 位域、seccfg v4 布局、RPMB 帧结构都有实机验证），
但它是 **AGPL-3.0-or-later**。AGPLv3 代码可以并入 GPLv3 作品（GPLv3 §13），
但**结合后的作品须同时满足 AGPLv3 §13 的网络交互条款**。
本项目同仓库的 `kun-server` 是网络服务 —— 虽然 `kun-mtk` 不链接它，
但为了避免「kun-mtk 被 AGPL 感染、进而牵连同仓库服务端」的争议，
MTK 相关实现一律**读思路、自己写**，每处参考在模块头部注明。

### penumbra 参考的具体内容（逐模块）

| kun-mtk 模块 | 参考 penumbra 的 | 参考内容 |
|---|---|---|
| `storage.rs` | `core/src/core/storage/{emmc,ufs,gpt}.rs` | eMMC 三地址空间模型（boot0/boot1/user 独立寻址）、UFS LU 独立寻址、GPT 头字段偏移 |
| `boot_control.rs` | `core/src/core/bootctrl.rs` | bootctrl 头 32 字节布局、SlotMetadata 位域（priority/tries/successful/verity）、magic `0x42414342`、活跃槽位标记位置 0x800 |
| `boot_control.rs`（seccfg） | `core/src/core/seccfg.rs` | seccfg v4 布局（magic 0x4D4D4D4D/0x45454545、字段偏移、512 字节定长） |
| `crypto.rs` | `core/src/core/crypto/sej.rs` | SEJ 模式枚举与密钥长度、RPMB 帧头 28 字节布局与结果码 |
| `exploit.rs` | `core/src/exploit/mod.rs` | Exploit/ExploitMeta/BootStage 契约形态、BootStage 四阶段划分（**不含**任何利用算法与载荷） |

「阅读参考实现」本身不产生许可证义务；列在这里是为了让后续维护者
知道这些技术结论是从哪里来的。

---

## 3. 维护说明

新增「复制进源码的第三方数据」时，**必须**在本文件增加一节，至少包含：
来源 URL、来源文件路径、来源许可、使用位置、修改情况、许可义务分析。

不写进 `THIRD_PARTY-NOTICES-RUST.md` 的原因：那个文件由
`cargo metadata` 生成，手工追加会在下次重新生成时丢失。

---

## 4. 2026-12-31：从「工具源码包」移植的数据与实现（Rust 版）

来源目录：`C:\Users\Administrator\Downloads\工具源码等36个文件\工具源码`（各工具的反编译/源码
恢复包，无上游仓库许可声明；以下均为**按格式/协议重写**或**只取数据**，不复制其代码文本）。

| 项 | 来源（包 → 文件/类） | 使用位置 | 情况 | 说明 |
|---|---|---|---|---|
| 欧加系 ROM 直链目录（318 机型 / 4050 条） | `xiaom op rom`（小洺 ROM 下载器）恢复工程 `restored/ROMDownloader/MainForm.cs` 的 `GetROMData()` | `crates/kun-app/resources/oplus_rom_catalog.json`（由 `tools/extract-oplus-rom-catalog.py` 生成）+ `kun-app/src/oplus_rom.rs` | **数据转录**（2025 年快照，链接来自 allawnofs 官方 CDN） | 只抽「机型 / 版本名 / URL」三个字段；数据可能有时效，使用前需抽样校验 |
| 欧加机型代号 → 市场名（60 条） | `Shawu_Tool_source_2026-07-19_03/decompiled_src/Shawu_Tool_full.cs` 的 `OcdtService.DEVICE_CODE_TO_MODEL` | `crates/kun-storage/src/device_codes.rs` | **数据转录**（常量表） | 大小写不敏感查找，另加模糊反查函数 |
| AVB 2.0 解析 / 签名 | 同上包 `avb_sign_lib/AvbSign.cs`（其自述为独立提取的托管实现） | `crates/kun-storage/src/avb.rs` | **按 AVB 2.0 公开规范 + 该文件描述的布局重写**（Rust + `rsa`/`sha2` crate） | 支持 footer / vbmeta 解析、hash/property 描述符、SHA256/512 × RSA2048/4096/8192 签名、`add_hash_footer` |
| 小米 OTA（miotaV3）查询 | `Shawu_Tool_full.cs` 的 `XiaomiOtaService` | `crates/kun-app/src/xiaomi_ota.rs` | **按协议重写**（AES-128-CBC + Base64URL + 响应解析） | 协议参数（AES key/IV、region 表）为协议事实；上文 §2 已记录 YuKongA/Xiaomi-Update-Info 为同接口的公开调研来源 |
| MTK scatter → 高通 rawprogram.xml | `scatter 转xml/反编译工作区/src/scatter_to_xml.py`（Yogesh Joshi） | `crates/kun-mtk/src/scatter_xml.rs` | **按算法重写** | 仅生成 XML 文本（512 扇区换算、`linear_start_addr` 优先） |
| 随包载荷 SHA-256 清单校验 | `scrcpy`（香菜投屏）`payload_manifest.py` / `verify_payload_manifest.py` 的思路 | `crates/kun-app/src/payload_manifest.rs` | **思路借鉴，独立实现** | 生成/校验相对路径清单（缺失 / 大小 / SHA-256） |
| 字库牌子（MiUfsProbe 同口径） | `字库检测` / `MiUfsProbe` 反编译源码 `StorageProbeResult.FromText`、`FirehoseProbe.Probe/Compact`、`MainForm.GetPortDevices` | `crates/kun-edl/src/storage_brand.rs`；`chip.rs::parse_storage_vendor_line` 改为委托该模块 | **口径移植**（逐字符对齐；C++ 版 `StorageBrandProbe` 头注释已注明同源 MiUfsProbe） | storage_type 小写、vendor 只 Trim、rawLine 兜底、引导文件挑选与 9008 端口判据 |
