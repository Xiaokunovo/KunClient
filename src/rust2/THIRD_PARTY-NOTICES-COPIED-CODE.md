# 第三方代码与数据来源声明（Rust 版补充）

> 本文件补充 `THIRD_PARTY-NOTICES-RUST.md`（那个清单由 `cargo metadata` 生成，
> 只覆盖 crate 依赖）。本文件记录**被复制进源码的第三方数据/代码**——
> 这类内容不会出现在 `Cargo.lock` 里，但同样有署名与许可证义务。

---

## 1. 小米 `<sig>` 内置兼容签名（2027-01-01 已移除）

旧版 `src/rust2/crates/kun-edl/src/xiaomi_sig.rs` 曾转录 **GeekFlashCore**
（<https://gitee.com/geekflashtool/GeekFlashCore>，AGPL-3.0）的
`XiaomiAuthentication.BuiltInSignatures` 5 条 Base64 签名常量（`BUILTIN_SIGNATURES`）
及配套的字符修正 / 解码逻辑（`decode_builtin`、`chip_may_use_builtin`）。

为消除版权与许可合规风险，2027-01-01 已删除全部内置签名数据、解码函数与自动尝试逻辑，
本仓库与发行包中**不再包含任何小米免授权签名数据**。`xiaomi_sig.rs` 现在仅保留
协议常量 `SIGNATURE_LENGTH = 256`；`edl_session` 遇到设备要求认证时直接报错，
提示用户改用 1.0.x 版本的「小米 · 自定义签名」提供签名。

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
