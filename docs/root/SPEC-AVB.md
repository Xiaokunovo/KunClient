# Y700Remote 四代 TB322FC「现场免解 BL Root」AVB / vbmeta 重签与 ABL 兼容性规范

> 目标：把 Y700Remote cold v3.2.3（.NET / C#，反编译于 `E:\flashtool\tmp\y700-decomp-clean`）
> 里**四代 TB322FC 现场动态 Root** 用到的 AVB 结构解析 / vbmeta 重签 / ABL 平台兼容判定，
> 逆向到「读完即可写 C++」的精度。本文只描述**该程序真实行为**（字段偏移、字节序、校验顺序、
> 错误文案均照抄），不做重新设计；凡与 AOSP 参考实现不同之处都标「⚠️坑」。
>
> 交叉文档：整体流程、EDL 写入、槽位、资源清单见 `docs/root/SPEC-FLOWS.md`（§5.3 为 AVB 概览，
> §5.5 为校验规则）。**若两份文档冲突，以本文的二进制字段/字节序为准**；本文 §7 列出与
> SPEC-FLOWS / SPEC-SUPPORT 的 5 处勘误/补充。
>
> 权威参照（AOSP 公开资料，用于补全「代码只读不写」的字段语义）：
> - avbtool（描述符/头部/尾部/公钥序列化的写侧定义）：
>   <https://android.googlesource.com/platform/external/avb/+/refs/heads/main/avbtool>
> - libavb 头文件（结构定义）：`avb_vbmeta_image.h`、`avb_hash_descriptor.h`、
>   `avb_hashtree_descriptor.h`、`avb_chain_partition_descriptor.h`、`avb_property_descriptor.h`、
>   `avb_kernel_cmdline_descriptor.h`、`avb_footer.h`、`avb_crypto.h`（本文引用 u-boot 镜像：
>   <https://git.embedded.cherry.de/jaguar-u-boot.git/plain/lib/libavb/avb_vbmeta_image.h>）
> - AOSP 测试私钥 `test/data/testkey_rsa4096.pem`（公开测试密钥，本程序内置的就是它）：
>   <https://android.googlesource.com/platform/external/avb/+/refs/heads/main/test/data/testkey_rsa4096.pem>

---

## 0. 来源、范围、混淆名与常量

### 0.1 逆向来源

| 项 | 位置 |
|---|---|
| 反编译 C# 源码 | `E:\flashtool\tmp\y700-decomp-clean\`（`B\*.cs`、`A\*.cs`；类/方法名混淆，字符串明文） |
| 原始安装目录（资源实体） | `C:\Program Files\Y700Remote\` |
| 工作区资源副本（C++ 工程内） | `E:\flashtool\src\cpp\resources\y700root\dynamic-root\` |
| AVB 核心 | `B\BG.cs` 的 `class Bg`（解析/重签）、`class BG`（常量/工具校验）、`B\BO.cs` 的 `class Bo`（验签） |
| 启动镜像 / footer / ramdisk | `B\BH.cs` 的 `class BH` |
| 四代动态 Root 计划构建 | `B\BJ.cs` 的 `class BJ`（第 43–210 行）；执行器 `class Bj.A(Ba,…)`（第 837–1022 行） |
| 四代原系统签名上下文 | `B\BB.cs` 的 `class Bb`（legacy 阈值、目标分区集、vbmeta_system 指纹校验） |
| ABL 兼容判定 | `B\BC.cs` 的 `class BC`（ABL 容器解析/平台证明）、`B\BK.cs` 的 `BK`/`Bk`（成对白名单） |
| OS4 启动链 | `B\BN.cs` 的 `class BN` |
| 整包预生成 Root 校验 | `A\aZ.cs` 的 `class aZ`/`class az`（`root_stock_systems.json`） |
| 预生成 profile 刷写 | `A\aX.cs`（`class aX`） |
| 资源 JSON | `root_profiles.json`、`root_hyperos4.json`、`root_system358.json`、`root_system259.json`、`root_stock_systems.json`、`dynamic_trust.json`、`dynamic_root_tools.json`、`root_objects.json` |

**先纠正三个线索偏差（避免按错误文件写代码）**：

1. `B\BR.cs` 第 184/220 行的 `SignData/VerifyData` 是**公告/更新记录的可信信封签名**（`y700-notice`），
   与 AVB 无关；`A\L.cs` 第 99–116 行同理是**授权响应签名**。四代 AVB 只出现在 `BG.cs`/`BO.cs`/`BH.cs`。
2. `B\BX.cs` 的 `vbmeta_parsed` 是**五代/无极构建记录 `gen5-build.json` 里的一个 bool 字段**
   （`new bX<…,bool,bool,bool>(…, raw_init_boot=true, vbmeta_parsed=false, hardware_tested=false)`，
   见 `B\BJ.cs:1211/1455`），表示「本次构建没有解析 vbmeta」，不是 AVB 结果模型。
3. 线索里说的「`B\BO.cs` 90–213 行 `new RSACryptoServiceProvider(...)`」正确，但**那是验签**（公钥导入）；
   **重签**在 `B\BG.cs` 254–383 行，私钥来源 `bin\dynamic-root\aosp-test-avb.xml`。
   另外 `BG.cs` 的 `class Bg` 只有 136–458 行，其余是同文件的 WinForms 类 `bG`，不要误读。

### 0.2 混淆名 → 语义对照（只列本文用到的）

| 混淆名 | 语义 |
|---|---|
| `Bg` | AVB vbmeta 解析/重签器：`Header/Auth/Aux/Tail` 四段 + 描述符遍历 + 重签 |
| `Bg.A`（嵌套类） | 一个描述符游标：`Tag(ulong)`、`At(相对 Aux 起点)`、`Size(16+nbf)` |
| `Bg.a(byte[])` | 把 vbmeta 镜像切成 `Header(256)/Auth/Aux/Tail` |
| `Bg.A(Dictionary<string,byte[]>, Dictionary<string,byte[]>)` | **重签入口**：更新 hash 描述符/chain 公钥后重签，返回新 vbmeta |
| `Bg.A(Dictionary<string,string>, string[])` / `A(Dictionary<string,string>)` | 只校验（hash 描述符 / chain 描述符） |
| `Bo.A(string file, string expectedKeySha256)` | 对**整分区镜像**做 AVB 验签（自动识别 footer 或裸 vbmeta） |
| `Bo.A(string file, Bn desc)` | 按 hash 描述符校验镜像前 `image_size` 字节：`SHA256(salt‖content)` |
| `BH.A(byte[])` | 从带 footer 的镜像里取出内嵌 vbmeta |
| `BH.a(byte[])` | 取镜像原始内容（前 `footer.original_image_size` 字节） |
| `BH.A(byte[],byte[],string,out byte[])` | **重组启动镜像**：4096 对齐内容 + 新 vbmeta + 更新 footer |
| `BH.B(byte[])` / `BH.D(byte[])` | 分别从 boot / init_boot 取出 kernel / ramdisk |
| `BC.A(string)` | 解析一个 1 MiB ABL 签名容器（ELF32+元数据+hash 表+ECDSA 签名+3 级证书链） |
| `BC.A(string,string)` | ABL 平台兼容证明：比较 ELF 头/平台元数据/中间证书/根证书 |
| `BN.A(string)` | 该文件是否 OS4 动态 ABL（`sha256 == 64fbd81f…`） |
| `BN.A(Dictionary<string,string>)` | **私有** OS4 完整启动链证明（vendor_boot 指纹、vbmeta 描述符集合、内嵌描述符逐字节相等）；由 `BN.a` 处理 `vendor_boot` 时惰性调用，见 §5.2 |
| `BN.a(Dictionary<string,string>)` | OS4 六分区字节白名单（`root_hyperos4.json`） |
| `Bb` | 四代「原系统签名」上下文：`Firmware`、`Legacy`、目标分区集合、`vbmeta_system` 指纹校验 |
| `aZ`/`az` | 从完整刷机包预生成 Root 时，核对整包里的原厂启动链（`root_stock_systems.json`） |

### 0.3 常量表（照抄，全部小写 hex）

| 名称 | 值 | 用途 |
|---|---|---|
| `BG.TestKeyHash` | `7728e30f50bfa5cea165f473175a08803f6a8346642b5aa10913e9d9e6defef6` | AOSP 测试公钥 blob 的 SHA256；重签后 vbmeta 的验签锚点 |
| `BG.OemKeyHash` | `7b34b55104c8f0f48ae3763b1b20990aa9f8f5f0dffb838d7e31ef506c819281` | 联想 OEM 公钥 blob 的 SHA256（只有常数，无私钥） |
| `BG.StockKernelHash` | `55d1056dd3d11e8cb5ab069a6ccb041731a5d03daadcca6d611fe1f8b3952b05` | 原厂 kernel 二进制 SHA256；相等则 boot 无需改 |
| `BN.Id` | `hyperos4v1` | OS4 分路 id |
| `BN.DynamicAblHash` | `64fbd81f56e466802ff388ce064ac25cd13352d8bda93efae061a295bf774d84` | OS4 配套 ABL（1 MiB）的 SHA256 |
| `BN.OwnerVendorHash` | `311cbe47535d4fb1bcaad9c0d2808d97a132250b95f11ae30064ab9506591b51` | OS4 移植包 vendor_boot（100,663,296 B）SHA256 |
| `aosp-test-avb.xml` | len `3219`，sha256 `7fd927c893e0e1fd7c89d3ec6e9303b82ccec149cfd2480d4386f65452064811` | RSA-4096 私钥（.NET `RSAKeyValue` XML 格式） |
| `test-abl.bin` | len `1048576`，sha256 `c086aba52332a213256f5234a332e37eb3437a2ced1f3fbe75bde1847b1f865a` | 免解 BL 用的配套 ABL（平台签名不变、载荷被改） |
| `dynamic_trust.json` | `abl_sha256` = {`e7062378…`（.259 原厂 ABL）, `890fbb34…`（.358 原厂 ABL）, `c086aba5…`（test-abl.bin）} | ABL 免平台证明白名单 |
| `BK` 成对白名单 | abl=`bae0d9fe40ab05348d2d756679875d4fe4aa02f146c87b670e98c778db252896`，vbmeta_system=`91cc44a5c1e584f10bac042989760c1dfa468d1bf60a174300cdfbe77a06300a` | 旧版原系统（硬编码） |
| `Bk` 成对白名单 | abl=`811489f0cefb662bccf91a89d2b50187cc1e8fb949486421fe19f820981ecae0`，vbmeta_system=`5d71d9f1384c6ec719c66caf01e28c7cd7569711bad70e8e0daf369c4755a2e1` | 旧版原系统（硬编码） |

### 0.4 本文用到的分区尺寸（四代 TB322FC，全部固件一致）

来源：`root_system358.json` / `root_system259.json` / `root_hyperos4.json` 的 `layout`（112 分区，三份相同）。

| 分区（A 槽 = `_a`） | Lun | Count(扇区) | 字节 |
|---|---|---|---|
| `boot_a` | 4 | 24576 | 100,663,296（96 MiB） |
| `init_boot_a` | 4 | 2048 | 8,388,608（8 MiB） |
| `vbmeta_a` | 4 | 16 | 65,536（64 KiB） |
| `abl_a` | 4 | 256 | 1,048,576（1 MiB） |
| `vbmeta_system_a` | 0 | 16 | 65,536 |
| `recovery_a` | 4 | 25600 | 104,857,600 |
| `dtbo_a` | 4 | 8192 | 33,554,432 |
| `vendor_boot_a` | 4 | 24576 | 100,663,296 |
| `pvmfw_a` | 4 | 256 | 1,048,576 |
| `misc` | 0 | 256 | 1,048,576 |

> 写盘口径：现场动态 Root 生成的文件长度必须等于**分区字节数**（`Count*4096`），
> 写完完整回读再比对 SHA256。`vbmeta` 生成物长度 = 输入 `vbmeta` 文件长度（含尾部零填充）。

### 0.5 实现者速查（6 步，细节见后文对应章节）

给 `impl-avb` 的最小实现顺序（其余内容都可以等这 6 步跑通后再补）：

1. **切分**：`AVB0` + `u64BE@12/20` → `Header(256)‖Auth‖Aux‖Tail`（§1.1）。所有多字节字段**大端**。
2. **改 init_boot hash 描述符**：`image_size = C`；`digest = SHA256(原salt‖4096对齐内容)`（§2.3）。
3. **（仅 boot 重签时）改 boot chain 描述符**：`public_key = AVB公钥blob(测试密钥)`，长度必须与原
   `public_key_len` 相等（§2.3、§3.3）。
4. **构造公钥 blob**：`u32BE(4096)‖u32BE(n0inv)‖n(512BE)‖rr(512BE)`，1032 B，SHA256 必须是
   `7728e30f…`（§1.4；可用文档内给的 XML/PEM 生成并断言）。
5. **重签**：`SHA256(Header‖Aux)` → PKCS#1 v1.5 SHA-256 512 B；写 `Auth[hash_offset]`、
   `Auth[signature_offset]`（§2.4）。Header 不改。
6. **重组启动镜像**：`4096对齐内容‖新vbmeta‖0…0‖AVBf`；footer 的 `original_image_size=vbmeta_offset=内容长度`、
   `vbmeta_size=vbmeta段长度`；容量 `内容+vbmeta ≤ 分区字节数−4096`（§2.6）。

---

## 1. vbmeta 二进制布局（AvbVBMetaImageHeader）

### 1.1 三段式

一个 vbmeta 镜像（裸 `vbmeta` 分区，或启动镜像尾部内嵌的那一段）固定由四部分组成：

```
偏移 0            256        256+A          256+A+U              末尾
+----------------+-----------+--------------+--------------------+
| Header (256 B) | Auth (A B)| Aux (U B)    | Tail（原样保留）    |
+----------------+-----------+--------------+--------------------+
```

- **Auth / Aux 长度在 Header 里给出**，不在别处；`Tail = 文件剩余字节`（常见情况：vbmeta 分区
  64 KiB 里除三段外全 0；启动镜像内嵌 vbmeta 的 `Tail` 为空）。
- `Bg.a(byte[])`（`BG.cs:185-208`）的切分与合法性判定（顺序照抄）：

| 顺序 | 判定 | 失败文案 |
|---|---|---|
| 1 | `len >= 256` 且 `ASCII(data[0..4]) == "AVB0"` | `缺少 AVB 头` |
| 2 | `A = u64BE@12`；`U = u64BE@20` | — |
| 3 | `0 <= A <= 4096`，`0 <= U <= 1048576`，`256+A+U <= len` | `AVB 区域无效` |
| 4 | `Header=data[0..256)`，`Auth=data[256..256+A)`，`Aux=data[256+A..256+A+U)`，`Tail=data[256+A+U..len)` | — |

> ⚠️坑：**AVB 多字节字段一律大端（network byte order）**。`BG.cs` 里 `ulong/uint` 读取用
> `num=(num<<8)|b` 手工拼大端；`BH/BO` 的 footer/header 读取同样走大端。写 C++ 时不要按 x86
> 小端直觉 `memcpy`。SPEC-FLOWS §5.3.3 里「u64 LE」的表述有误（见 §7 勘误表）。

### 1.2 AvbVBMetaImageHeader 全字段（256 B，全部大端）

权威定义（libavb `avb_vbmeta_image.h`，与 avbtool 的 `FORMAT_STRING` 一致）：

| 偏移 | 长度 | 字段 | 本程序用法 |
|---|---|---|---|
| 0 | 4 | `magic` = `"AVB0"` | `Bg.a` 必须；`Bo.A` 必须 |
| 4 | 4 | `required_libavb_version_major` | 不读写（保留原值） |
| 8 | 4 | `required_libavb_version_minor` | 同上 |
| 12 | 8 | `authentication_data_block_size`（`A`） | 切分 Auth；`Bg.a` 限 ≤4096 |
| 20 | 8 | `auxiliary_data_block_size`（`U`） | 切分 Aux；限 ≤1048576 |
| 28 | 4 | `algorithm_type` | 0=NONE，1=SHA256_RSA2048，2=SHA256_RSA4096（3..6 未用） |
| 32 | 8 | `hash_offset`（Auth 内） | 重签时写 digest 的位置 |
| 40 | 8 | `hash_size` | 重签要求 `== 32` |
| 48 | 8 | `signature_offset`（Auth 内） | 重签时写签名 |
| 56 | 8 | `signature_size` | 重签要求 `== 512` |
| 64 | 8 | `public_key_offset`（Aux 内） | 取公钥 blob / 重签时覆盖公钥 |
| 72 | 8 | `public_key_size` | 取公钥 blob；重签要求 `== 1032` |
| 80 | 8 | `public_key_metadata_offset` | 不校验、不修改（**原样保留**） |
| 88 | 8 | `public_key_metadata_size` | 同上 |
| 96 | 8 | **`descriptors_offset`**（Aux 内） | `Bg.A()` 描述符遍历起点 |
| 104 | 8 | **`descriptors_size`** | 描述符区长度 |
| 112 | 8 | `rollback_index` | 不修改；OS4 分支要求 `== 0` |
| 120 | 4 | `flags` | 不修改；OS4 分支要求 `== 0` |
| 124 | 4 | `rollback_index_location`（AVB≥1.1；旧版为 reserved0） | 不修改、不校验 |
| 128 | 48 | `release_string`（NUL 结尾，48 B） | 不修改（保原字符串） |
| 176 | 80 | `reserved` | 不修改 |

字段覆盖关系：`Auth = [256, 256+A)`，`Aux = [256+A, 256+A+U)`；
`hash/signature` 的偏移是**相对 Auth 起点**，`public_key/descriptors` 的偏移是**相对 Aux 起点**。

标准 avbtool 产物（可作为 C++ 自建 vbmeta 时的默认值）：`hash_offset=0`、`hash_size=32`、
`signature_offset=32`、`signature_size=512`、`A = round_up(32+512, 64) = 576`；
`descriptors_offset=0`、`public_key_offset=descriptors_size`、`public_key_size=1032`、
`U = round_up(descriptors_size+1032+pkmd_size, 64)`。
但本程序的重签**不重建**这些值，而是**读原头、按原偏移覆盖字节**（见 §2.4）。

### 1.3 描述符区 TLV（tag 0/1/2/3/4）

#### 1.3.1 通用头与遍历规则

```
+----------------+------------------------+-------------------------------+
| tag     u64 BE | num_bytes_following u64| payload（nbf 字节，nbf % 8==0）|
+----------------+------------------------+-------------------------------+
```
- 描述符总长 `16 + nbf`，`nbf` 必须是 **8 的倍数**（含 payload 尾部补 0）。
- 遍历（`Bg.A()`，`BG.cs:210-242`）：
  1. `pos = descriptors_offset(96)`，`end = pos + descriptors_size(104)`；`end > Aux.Length` → `AVB 描述符越界`；
  2. 循环：`tag = u64BE(Aux,pos)`，`nbf = u64BE(Aux,pos+8)`；要求 `nbf >= 0`、`nbf % 8 == 0`、
     `pos + 16 + nbf <= end`，否则 `AVB 描述符无效`；
  3. 产出 `{Tag, At=pos, Size=16+nbf}`；`pos += Size`；
  4. 循环结束必须 `pos == end`，否则 `AVB 描述符长度无效`。
- 只认识 tag 0/1/2/3/4；**未知 tag 合法**（长度自洽时直接跳过）。本程序对所有 tag 都按 TLV 跳过，
  仅对 tag 2（hash）与 tag 4（chain）做“按名匹配”的读写。

#### 1.3.2 tag=0 property（`AvbPropertyDescriptor`）

| 偏移 | 长度 | 字段 |
|---|---|---|
| 0 | 8 | tag = 0 |
| 8 | 8 | nbf |
| 16 | 8 | `key_num_bytes`（key 字节数，**不含** NUL） |
| 24 | 8 | `value_num_bytes`（不含 NUL） |
| 32 | `key_len` | key（UTF-8） |
| 32+key_len | 1 | `\0` |
| 33+key_len | `value_len` | value（UTF-8/任意字节） |
| 33+key_len+value_len | 1 | `\0` |
| … | 补 0 | 到 total 为 8 的倍数 |

`nbf = round_up(16 + key_len + 1 + value_len + 1, 8)`。本程序只读：`Bb.A(dict)` 从
`vbmeta_system` 里找 key 以 `.fingerprint` 结尾的属性，取 value 做正则校验（见 §5.1）。

#### 1.3.3 tag=1 hashtree（`AvbHashtreeDescriptor`）—— 本流程不改，但必须能跳过

| 偏移 | 长度 | 字段 |
|---|---|---|
| 0 | 8 | tag = 1 |
| 8 | 8 | nbf |
| 16 | 4 | `dm_verity_version` |
| 20 | 8 | `image_size`（补到块大小的镜像长度） |
| 28 | 8 | `tree_offset` |
| 36 | 8 | `tree_size` |
| 44 | 4 | `data_block_size` |
| 48 | 4 | `hash_block_size` |
| 52 | 4 | `fec_num_roots` |
| 56 | 8 | `fec_offset` |
| 64 | 8 | `fec_size` |
| 72 | 32 | `hash_algorithm[32]`（ASCII） |
| 104 | 4 | `partition_name_len` |
| 108 | 4 | `salt_len` |
| 112 | 4 | `root_digest_len` |
| 116 | 4 | `flags` |
| 120 | 60 | reserved |
| 180 | … | partition_name ‖ salt ‖ root_digest，补 0 到 8 对齐 |

#### 1.3.4 tag=2 hash（`AvbHashDescriptor`）—— 四代重签的主对象

| 偏移 | 长度 | 字段 | 本程序用法 |
|---|---|---|---|
| 0 | 8 | tag = 2 | 匹配 |
| 8 | 8 | nbf | 遍历用 |
| 16 | 8 | `image_size` | **改写**为“新内容长度” |
| 24 | 32 | `hash_algorithm[32]`（ASCII `"sha256"`，后补 NUL） | 必须 `== "sha256"`，否则 `不支持的 AVB 哈希算法` |
| 56 | 4 | `partition_name_len`（**不含 NUL**） | 读名字 |
| 60 | 4 | `salt_len` | 读 salt |
| 64 | 4 | `digest_len` | 必须 `== 32`（否则同上文案） |
| 68 | 4 | `flags` | 不改（常见 0 或 1=`DO_NOT_USE_AB`） |
| 72 | 60 | reserved | 不改 |
| 132 | `name_len` | `partition_name`（UTF-8，**不含 NUL**） | 与 `dict` 的键匹配 |
| 132+name_len | `salt_len` | `salt` | **原样保留**（不重新生成随机 salt） |
| 132+name_len+salt_len | `digest_len` | `digest` | **改写** |
| … | 补 0 | 到 total 为 8 的倍数 |

`nbf = round_up(132-16 + name_len + salt_len + digest_len, 8) = round_up(116+…, 8)`。
**原厂描述符默认形态**（avbtool 默认；本机没有原厂 vbmeta 样本，按 avbtool 写侧定义与代码支持面推断）：
`salt_len = 32`、`digest_len = 32`、`hash_algorithm = "sha256"`；重签时这些长度字段不改。

#### 1.3.5 tag=3 kernel cmdline（`AvbKernelCmdlineDescriptor`）

| 偏移 | 长度 | 字段 |
|---|---|---|
| 0 | 8 | tag = 3 |
| 8 | 8 | nbf |
| 16 | 4 | `flags`（bit0=USE_ONLY_IF_HASHTREE_NOT_DISABLED，bit1=…DISABLED） |
| 20 | 4 | `kernel_cmdline_length`（不含 NUL） |
| 24 | … | cmdline 字节，补 0 到 8 对齐 |

本程序不解析、不改。

#### 1.3.6 tag=4 chain partition（`AvbChainPartitionDescriptor`）——重签 boot 时改公钥

| 偏移 | 长度 | 字段 | 本程序用法 |
|---|---|---|---|
| 0 | 8 | tag = 4 | 匹配 |
| 8 | 8 | nbf | 遍历 |
| 16 | 4 | `rollback_index_location` | **不改**（AVB 要求 ≥1；本机常见 1/2/3 之类） |
| 20 | 4 | `partition_name_len`（不含 NUL） | 读名字 |
| 24 | 4 | `public_key_len` | 与替换公钥 blob 长度比较 |
| 28 | 4 | `flags`（AVB≥1.3；旧版该 4 字节属 reserved） | 不改 |
| 32 | 60 | reserved | 不改 |
| 92 | `name_len` | `partition_name` | 与 `dict` 的键匹配 |
| 92+name_len | `public_key_len` | **AVB 公钥 blob**（见 §1.4） | **可整段覆盖**（等长） |
| … | 补 0 | 到 8 倍数 |

`nbf = round_up(92-16 + name_len + public_key_len, 8) = round_up(76+…, 8)`。
⚠️ 本程序读 `public_key_len@24`、名字从 `@92` 起 —— 与 avbtool 现行写法一致（`SIZE=92`）。

### 1.4 Aux blob：AVB RSA 公钥 blob（重签的核心数据结构）

`AvbRSAPublicKeyHeader`（libavb `avb_crypto.h`）：公钥只存 `(n, e)`，`e` 固定 65537，另存两个
预计算值加速验签。序列化格式（AVB 大端）：

```
+-------------------+---------------------+---------------------+
| key_num_bits u32BE| n0inv u32BE         | modulus n（bits/8） | rr（bits/8）     |
+-------------------+---------------------+---------------------+------------------+
 0                   4                     8                     8+bits/8
总长 = 8 + bits/4   （RSA-4096 → 8 + 1024 = 1032 字节；RSA-2048 → 520）
```

- `bits = 4096`（本设备/本工具固定；`BG.A(RSACryptoServiceProvider)` 只从 RSA 的 `Modulus`
  推导，`array[2]=0x10` 即 `bits=0x1000=4096` 的大端高字节）。
- `n0inv = (-1 / n) mod 2^32`，其中“n”取模数**最低 32 位**。C# 实现（`BG.cs:254-280`，
  可直接搬到 C++ 的 `uint32_t`）：

```c
u32 n_low = be32(modulus + modulus_len - 4);   // 模数最后 4 字节按大端读 = n mod 2^32
u32 inv = 1;
for (int i = 0; i < 5; i++) inv = inv * (2u - n_low * inv);  // u32 自然回绕（牛顿迭代）
u32 n0inv = 0u - inv;                          // 取负
```

- `rr = 2^(2*bits) mod n = 2^8192 mod n`，写成 `bits/8` 字节大端（左侧补 0）。
  C# 用 `BigInteger.ModPow(2, 8192, n)`，再把 `ToByteArray()`（小端）逐字节倒序写进末尾
  `bits/8` 字节；C++ 用 Boost.Multiprecision / OpenSSL BN_mod_exp 即可。
- 该 blob 的 SHA256 就是“公钥哈希”，即 `Bg.B()` 的返回值、`root_profiles.json.public_key_sha256`、
  以及重签/验签时比较的 key hash。
- **实测参考向量**（`aosp-test-avb.xml` 的公钥 blob，`testkey_rsa4096`）：

| 项 | 值 |
|---|---|
| blob 长度 | 1032 |
| blob SHA256 | `7728e30f50bfa5cea165f473175a08803f6a8346642b5aa10913e9d9e6defef6` |
| 前 8 字节 | `00001000 55d904ad`（bits=4096，n0inv=0x55d904ad） |
| modulus SHA256 | `36949b827927c883836897ab67eb01360795186cb81faca37ef7de583a1b65b1` |
| rr SHA256 | `2404ca7da63d2de1be2a9e221659482825a4bbf6221d57a583acb29ac4ffe7d4` |
| modulus 十六进制开头 | `d804afe3d3846c7e0d893dc28cd31255e962c9f10f5ecc1672ab447c2c654a94b5…` |

> C++ 单元测试建议：把 `aosp-test-avb.xml` 的 `Modulus` 解出来按上式序列化，断言 1032 字节且
> SHA256 == `7728e30f…`。本文已验证通过（与 `root_profiles.json` 的 `public_key_sha256` 一致）。

### 1.5 Auth block 标准布局（重签只按 offset 覆盖，不重建）

avbtool 产物（`_generate_vbmeta_blob`）：`A = round_up(hash_size + sig_size, 64)`；
`hash_offset = 0`、`hash_size = 32`、`signature_offset = 32`、`signature_size = 512`
（RSA-4096；RSA-2048 时 sig=256，A=320）。即：

```
Auth = [ hash(32) | signature(512) | 补 0 到 576 ]
位置:    0          32               544        576
```

但注意：**本程序不假定该布局**，它从 Header 的 `hash_offset/signature_offset` 读位置，
按 `hash_size/signature_size` 长度覆盖；只要原头声明的是 `alg=2/hash=32/sig=512` 就能工作
（极端情况：原厂用了别的对齐，也照样按原偏移写）。

### 1.6 AVB footer（`AVBf`，64 B，全部大端）

| 偏移 | 长度 | 字段 |
|---|---|---|
| 0 | 4 | magic `"AVBf"` |
| 4 | 4 | `version_major`（1） |
| 8 | 4 | `version_minor`（0） |
| 12 | 8 | `original_image_size`（原始内容长度；**不含** vbmeta/footer） |
| 20 | 8 | `vbmeta_offset`（vbmeta 在本镜像内的偏移） |
| 28 | 8 | `vbmeta_size`（Header+Auth+Aux，不含补块） |
| 36 | 28 | reserved（0） |

读取规则（`BH.A/BH.a`，`BH.cs:93-106`；`Bo.A`，`BO.cs:121-159`）：
- footer 固定是**文件/分区最后 64 字节**（`len-64`）；`u64BE@len-52` = `original_image_size`、
  `u64BE@len-44` = `vbmeta_offset`、`u64BE@len-36` = `vbmeta_size`。
- footer 必须存在；若镜像开头 4 字节就是 `AVB0`，则视为“裸 vbmeta”（`vbmeta` 分区文件），
  不走 footer 路径。
- 内嵌 vbmeta 读取区间 `[vbmeta_offset, vbmeta_offset+vbmeta_size)`，**不做 4096 补块**。

---

## 2. vbmeta 重签算法（`Bg.A(hashes, keyMap)`，`BG.cs:282-383`）

### 2.1 私钥来源与性质

| 项 | 值 |
|---|---|
| 文件 | `C:\Program Files\Y700Remote\bin\dynamic-root\aosp-test-avb.xml`（工作区 `src\cpp\resources\y700root\dynamic-root\aosp-test-avb.xml`） |
| 长度/SHA256 | `3219` / `7fd927c893e0e1fd7c89d3ec6e9303b82ccec149cfd2480d4386f65452064811` |
| 格式 | .NET `RSACryptoServiceProvider.FromXmlString` 的 `<RSAKeyValue>` XML：`Modulus`(512 B base64)、`Exponent`(3 B=`01 00 01`)、`P`/`Q`/`DP`/`DQ`/`InverseQ`(各 256 B)、`D`(512 B)，全部 base64 大端无符号整数 |
| 算法 | **RSA-4096，e=65537**；`RSACryptoServiceProvider(4096)` 后 `FromXmlString`，`PersistKeyInCsp=false` |
| 本质 | AOSP 公开测试私钥 `external/avb/test/data/testkey_rsa4096.pem` 的等价重编码（`来源与许可.txt` 明确说明），**不是联想 OEM 私钥** |
| 公钥 blob | 见 §1.4，SHA256 = `7728e30f…`（`BG.TestKeyHash`） |

> 注意：**AVB 没有 X.509 证书概念**。所谓“证书/公钥来源”就是这把 RSA 私钥；签名时把由它导出的
> AVB 公钥 blob 写进 vbmeta 的 Aux，验签方用该 blob 的 SHA256 识别“这是 AOSP 测试密钥”。
> 联想 OEM 私钥不在程序里（只有 `OemKeyHash` 常数用于识别原厂签名）。

### 2.2 输入/输出

```
输入：
  byte[] vbmeta_in            // 完整 vbmeta 文件（裸分区镜像，或从启动镜像 footer 取出的内嵌段）
  dict<string,byte[]> hashes  // 分区名 → 新镜像内容（用于更新 tag=2 hash 描述符）
  dict<string,byte[]> keys    // 分区名 → 新 AVB 公钥 blob（用于更新 tag=4 chain 描述符；可 null）
输出：
  byte[] vbmeta_out           // Header‖Auth‖Aux‖Tail，长度与 vbmeta_in 完全一致
副作用：无（纯函数；不读时间/随机数，salt 全部沿用原值 → 同输入必同输出）
```

### 2.3 描述符更新规则（按 TLV 顺序单遍处理）

对每个描述符 `d`（`At` 为相对 Aux 起点的偏移）：

**tag=2（hash）且 `dict hashes` 含该分区名**：

```
name_len   = u32BE(Aux, At+56)      // 不含 NUL
salt_len   = u32BE(Aux, At+60)
digest_len = u32BE(Aux, At+64)      // 必须 32
name       = UTF8(Aux, At+132, name_len)
if (ASCII(Aux,At+24,32).TrimEnd('\0') != "sha256" || digest_len != 32)
        throw "不支持的 AVB 哈希算法"
salt       = Aux[At+132+name_len .. +salt_len]
content    = hashes[name]
digest     = SHA256(salt ‖ content[0 .. content.Length])       // 注意：先 salt 后内容
u64BE(Aux, At+16) = content.Length                              // image_size
Aux[At+132+name_len+salt_len .. +32] = digest                   // 只覆盖 digest 32 字节
```

- **只改** `image_size` 与 `digest`；`name/salt/flags/reserved/nbf` 原样。
- `content` 是“新启动镜像的原始内容”，长度 = 4096 对齐后的长度（见 §2.6），即调用方传入
  `hashes["init_boot"] = BH.a(init_boot′)`（`footer.original_image_size` 那段）；不是整分区文件。
- 若 `hashes` 有键但没有任何描述符匹配到 → 最终统一报 `AVB 缺少待更新的分区描述符`。

**tag=4（chain）且 `dict keys` 含该分区名**：

```
name_len = u32BE(Aux, At+20)
pk_len   = u32BE(Aux, At+24)
name     = UTF8(Aux, At+92, name_len)
pub      = keys[name]                      // 新 AVB 公钥 blob（1024+8=1032 B）
if (pk_len != pub.Length) throw "AVB 链公钥长度不同"
Aux[At+92+name_len .. +pk_len] = pub       // 等长覆盖；rollback_index_location 不动
```

**tag=0/1/3 或名字不匹配的 tag=2/4**：完全跳过（字节原样保留）。

**完整性判定**：遍历结束后
`hashes.Keys.Any(k => !seen.Matches(k)) || keys.Keys.Any(k => !chains.Matches(k))`
→ 抛 `AVB 缺少待更新的分区描述符`（“每个请求更新的分区都必须真的存在对应描述符”）。

### 2.4 签名计算与写回

设 `H = 256` 头部、`A = auth 长度`、`U = aux 长度`。

| 步骤 | 操作 | 细节 |
|---|---|---|
| S1 | `alg = u32BE(Header,28)` | `0`=`NONE`，`1`=`SHA256_RSA2048`，`2`=`SHA256_RSA4096` |
| S2 | `alg == 0` 分支 | 要求 `Auth.Length == 0`，否则抛 `无签名 AVB 头包含认证数据`；**不签名**，直接返回 `Header‖Auth‖Aux‖Tail` |
| S3 | `alg != 0` 前置校验 | 必须 `alg == 2 且 u64BE(Header,40)==32 且 u64BE(Header,56)==512`，否则抛 `动态签名不支持此算法` |
| S4 | 载入私钥 | `new RSACryptoServiceProvider(4096)` + `FromXmlString(aosp-test-avb.xml)`；`PersistKeyInCsp=false` |
| S5 | 构造公钥 blob | `blob = encode_avb_rsa_pubkey(rsa)`（§1.4），必须 `SHA256(blob) == TestKeyHash` 且 `u64BE(Header,72) == blob.Length`，否则抛 `公开 AOSP 测试密钥不匹配` |
| S6 | 写公钥 | `Aux[u64BE(Header,64) .. +1032] = blob`（**等长覆盖**，故原头必须本来就是 RSA-4096/1032，否则 S5 失败） |
| S7 | 算摘要 | `digest = SHA256(Header[0..256] ‖ Aux[0..U])` —— **覆盖范围 = Header + Aux，不含 Auth、不含 Tail**；Header 用“当前内存中的头”（S6 只改了 Aux，Header 未改） |
| S8 | 写摘要 | `Auth[u64BE(Header,32) .. +32] = digest`（偏移相对 Auth 起点） |
| S9 | 算签名 | `sig = RSA_PKCS1v1.5_SHA256_Sign(digest)`，512 B；**等价于** `RSACryptoServiceProvider.SignHash(digest, CryptoConfig.MapNameToOID("SHA256"))` |
| S10 | 写签名 | `Auth[u64BE(Header,48) .. +512] = sig` |
| S11 | 返回 | `Header ‖ Auth ‖ Aux ‖ Tail`（长度不变；Tail 为原文件尾部零填充） |

**PKCS#1 v1.5 细节**（C++ 手写 RSA 私有运算时必须一致）：

```
EM = 00 01 FF * 458 00 ‖ DigestInfo_SHA256 ‖ digest        // 总长 512
DigestInfo_SHA256 = 30 31 30 0d 06 09 60 86 48 01 65 03 04 02 01 05 00 04 20  （19 B）
sig = EM^d mod n                                           // 大端 512 B
```

`DigestInfo` 由 .NET `SignHash(…, "SHA256")` 自动加；用 Windows CNG 时
`BCryptSignHash(hHash, {BCRYPT_PKCS1_PADDING_INFO, L"SHA256"}, …)` 会自动加同一前缀；
用 OpenSSL `RSA_sign(NID_sha256, digest, …)` 同理。**不要**自己对 512 字节 `Header‖Aux`
做整套 PKCS#1（本程序是 SignHash，但两者数学等价）。

> 关键不变量：本程序**从不修改 Header**（除 S6/S8/S10 只写 Aux/Auth 的字节）。
> 因此 `required_libavb_version_*`、`hash_offset/signature_offset`、`public_key_offset/size`、
> `descriptors_offset/size`、`rollback_index`、`flags`、`rollback_index_location`、`release_string`、
> `public_key_metadata_*` 全部沿用原厂值。C++ 复刻时也不要“顺手重算/清零”这些字段。

### 2.5 该函数的错误文案（按触发顺序）

| 触发 | 文案（精确） |
|---|---|
| `Bg.a` 切分非法 | `缺少 AVB 头` / `AVB 区域无效` / `AVB 字段越界` / `AVB 数据越界` |
| 描述符遍历非法 | `AVB 描述符越界` / `AVB 描述符无效` / `AVB 描述符长度无效` |
| tag=2 算法不支持 | `不支持的 AVB 哈希算法` |
| tag=4 公钥长度不等 | `AVB 链公钥长度不同` |
| 请求更新的分区没找到描述符 | `AVB 缺少待更新的分区描述符` |
| `alg` 非 0/2 或 hash/sig 尺寸不对 | `动态签名不支持此算法` |
| 无签名头却带 Auth | `无签名 AVB 头包含认证数据` |
| 测试公钥 blob 哈希/尺寸不符 | `公开 AOSP 测试密钥不匹配` |

### 2.6 footer 重组：把新内容塞回启动分区镜像（`BH.A(P_0,P_1,P_2,out P_3)`，`BH.cs:108-130`）

函数签名：`A(byte[] oldImage, byte[] newContentUnpadded, string partName, out byte[] paddedContent)`。
这是 **boot / init_boot 重签的最终封装**：内嵌 vbmeta 重签 + footer 字段更新 + 分区零填充。

```
1. old_vbmeta = BH.A(oldImage)                  // footer.vbmeta_offset/size 处取出（§1.6）
2. C = round_up(newContentUnpadded.Length, 4096)
   padded = new byte[C]; padded[0..len] = newContentUnpadded   // 尾部补 0
3. new_vbmeta = Bg.a(old_vbmeta).A({partName: padded}, null)
        // 即 §2.3 tag=2 更新 image_size=C、digest=SHA256(oldSalt‖padded) + §2.4 重签
4. 容量检查：C + new_vbmeta.Length > oldImage.Length - 4096
        → throw "修补后镜像超过实际分区容量"
5. out = new byte[oldImage.Length]             // 长度 = 分区字节数，不变
   copy padded        到 out[0 .. C)
   copy new_vbmeta    到 out[C .. C+V)
   其余字节 = 0
6. footer = copy(oldImage[len-64 .. len])       // 保留 version/reserved 原值
   u64BE(footer,12) = C                        // original_image_size
   u64BE(footer,20) = C                        // vbmeta_offset
   u64BE(footer,28) = V                        // vbmeta_size
   copy footer 到 out[len-64 .. len)
7. out.paddedContent = padded（out 参数，供调用方更新外层 vbmeta 的 hash 描述符）
8. return out
```

由此得到的镜像布局：

```
0                 C                 C+V                 len-4096      len-64   len
+-----------------+-----------------+-------------------+-------------+--------+
| 4096 对齐内容   | vbmeta(H+A+U)   | 0（≥4096 空闲）   | 0 … 0       | footer |
+-----------------+-----------------+-------------------+-------------+--------+
|<- original_image_size ->|<- vbmeta_size ->|                              |<-64->|
```

要点：
- **vbmeta 不做 4096 补块**，它紧接在内容之后；`vbmeta_offset` 因为 `C` 已对齐自然是 4096 倍数。
- footer 放在分区最后 64 字节；它前面至少还有一个整 4096 块的零（step 4 的 `-4096` 正是给
  footer 所在块留位置）。这与 avbtool 的差异见 §2.7。
- `original_image_size = C`（对齐后的内容长度），不是“压缩 ramdisk 原始长度”。
- `out P_3`（padded content）在四代路径被调用方**丢弃**（`out var _`）；外层 vbmeta 的 hash
  描述符更新值由 `BH.a(init_boot′)` 重新读 `footer.original_image_size` 得到（= C），两者等价。
  不要用“ramdisk 压缩后长度”去写外层 `image_size`。

### 2.7 与 avbtool 写侧的差异（⚠️ 复刻时别“纠正”成 avbtool 做法）

| 项 | avbtool `add_hash_footer` | 本程序 `BH.A` | 后果 |
|---|---|---|---|
| vbmeta 位置 | 内容后，再把 vbmeta **补 0 到 4096 倍数** | 内容后**直接**放 vbmeta（不补块） | `footer.vbmeta_size` 均为三段真实长度；libavb 按 size 读，故可用 |
| footer 位置 | 文件最后 4096 块 = 前 4032 零 + 后 64 footer | 就是最后 64 字节（前面零由 out 初始化提供） | 等价 |
| 内容对齐 | 按文件块大小（4096）补 | 硬编码 4096 | 本机型 page=4096，等价 |
| salt | 默认 `/dev/urandom` 32 B（除非 `--salt`） | **不生成**，沿用原描述符 salt | 相同输入必得相同输出（可实现逐字节回归测试） |
| 头部字段 | 由 avbtool 全新生成 | **只读/只覆盖 Auth、Aux 内容**，Header 不动 | 必须按原 `hash_offset/signature_offset/public_key_offset` 写 |

### 2.8 C++ 参考伪代码（可直接落成 `kc::root::avb` 三个函数）

```cpp
struct VbmetaParts { QByteArray header, auth, aux, tail; };  // header.size()==256

bool splitVbmeta(const QByteArray& in, VbmetaParts* out, QString* err);   // §1.1
bool updateAndSign(VbmetaParts* v,                                       // §2.3+§2.4
                   const QHash<QString, QByteArray>& hashUpdates,
                   const QHash<QString, QByteArray>& chainKeyUpdates,
                   const AvbTestKey& key, QString* err);
QByteArray rebuildBootImage(const QByteArray& oldImage,                  // §2.6
                            const QByteArray& newContent,
                            const QString& partitionName,
                            QByteArray* paddedContent, QString* err);
```

`updateAndSign` 核心流程：

```
for each descriptor d in walk(v->aux, u64be(h,96), u64be(h,104)):
    if d.tag==2 && hashUpdates.contains(d.name):
        require sha256 + digest_len==32
        d.imageSize = hashUpdates[d.name].size()
        d.digest = SHA256(d.salt + hashUpdates[d.name])
    else if d.tag==4 && chainKeyUpdates.contains(d.name):
        require d.pubKeyLen == chainKeyUpdates[d.name].size()
        memcpy(aux + d.at + 92 + d.nameLen, newKey)
if any update key unmatched -> err "AVB 缺少待更新的分区描述符"
if u32be(h,28)==0:
    if v->auth.size()!=0 -> err "无签名 AVB 头包含认证数据"
else:
    require u32be(h,28)==2 && u64be(h,40)==32 && u64be(h,56)==512
    blob = encodeAvbPubkey(key)             // 1032 B, §1.4
    require sha256(blob)==TEST && u64be(h,72)==blob.size()
    memcpy(aux + u64be(h,64), blob, blob.size())
    digest = SHA256(v->header + v->aux)
    memcpy(auth + u64be(h,32), digest, 32)
    sig = key.signPkcs1Sha256(digest)       // 512 B
    memcpy(auth + u64be(h,48), sig, 512)
out = header+auth+aux+tail                  // 长度与输入相等
```

---

## 3. 四代 Root 到底签什么

### 3.1 两条产物路线（产物格式相同）

| 路线 | 触发 | 代码 | 产物 |
|---|---|---|---|
| **A. 现场动态** | 设备在线、现场提取分区后构建 | `B\BJ.cs:43-210`（`BJ.A`）+ `Bj.A`（四代执行器） | `root_boot.bin` / `root_init_boot.bin` / `root_vbmeta.bin` / `root_abl.bin` |
| **B. 预生成 profile** | 用内置/下载的 `root_profiles/<id>/{boot,init_boot,vbmeta,abl}.img` | `root_profiles.json` + `A\aX.cs` | 同格式的预签名镜像（`public_key_sha256=7728e30f…`、`RSA_signature_valid=true`、`top_and_footer_hash_match=true`、`other_vbmeta_descriptors_preserved=true`） |

两条路线都基于同一个 `Bg`/`BH` 写侧，产物可与本规范互验；第 3 章以路线 A 为主，
路线 B 的 AVB 事务见 §3.8。

### 3.2 动态路线：AVB 视角的完整步骤（`BJ.A` 逐段）

输入 `P_0` = 现场提取目录名→文件路径的字典，固定含
`{boot, init_boot, vbmeta, vbmeta_system, abl, recovery, dtbo, vendor_boot}`（OS4 另加 `pvmfw`）；
每个文件长度 = 该分区 `Count*4096`（§0.4）。`P_1` = 管理器 profile（`mode ∈ {LKM, APatch, GKI}`），
`P_4` = `Bb`（原系统签名上下文，可能 null）。

| # | 代码位置 | 操作（AVB 相关） |
|---|---|---|
| 1 | `BJ.cs:45` | `BG.A()`：校验 `bin\dynamic-root` 13 件工具的 length+SHA256（`dynamic_root_tools.json`） |
| 2 | `:46-47` | `bg2 = Bg.a(read(vbmeta))`；`keyHash = bg2.B()` = Aux 公钥 blob 的 SHA256 |
| 3 | `:48-51` | `keyHash ∉ {OemKeyHash, TestKeyHash}` → `现有 AVB 公钥不属于已核验的底层，停止修补` |
| 4 | `:52` | `Bo.A(vbmeta, keyHash)`：结构 + 摘要 + RSA 验签（§5.1） |
| 5 | `:53` | `bg2.A(P_0, null)`：所有 tag=2 描述符按名字找文件并校验 `SHA256(salt‖前 image_size 字节)`（缺失 → `启动链哈希缺少输入分区：<名>`；不符 → `整包 AVB 哈希与基准不一致：<名>`） |
| 6 | `:54` | `bg2.A(P_0)`：所有 tag=4 描述符按名字找分区文件，用分区内嵌 vbmeta 的公钥 blob 的 SHA256 与之比对（缺失 → `启动链缺少输入分区：<名>`；不符 → `启动链公钥不匹配`） |
| 7 | `:60-67` | 对 `boot`、`recovery`：`Bg.a(BH.A(read(file))).A({name: file}, null)` —— 启动镜像**内嵌 vbmeta 的自洽校验**（其 hash 描述符必须与镜像内容一致） |
| 8 | `:68-99` | ABL 判定与 `Bb` 校验（详见 §4）：决定 `flag`(OS4)、`flag2`(legacy)、是否用 `test-abl.bin` |
| 9 | `:100-140` | `array2 = read(boot)`；`array3 = BH.B(array2)` = boot v4 头 4096 起、长度 `kernel_size` 的 kernel 二进制。若 `SHA256(array3) != StockKernelHash` → 先尝试 kptools 反向还原（并核对 `dynamic_restore.json` 的 44 字节补丁），还原后的 `array3` 必须重新等于 `StockKernelHash`，否则 `实际内核二进制与内置驱动未验证匹配，停止修补；没有按版本名称猜测`。随后 **`flag3 = (SHA256(BH.B(array2)) != StockKernelHash)`**（注意重新从**原始** boot 读 kernel）——语义=“原 boot 的 kernel 不是原厂，本次需要改写 boot”，即使还原成功也仍为 true |
| 10 | `:141-153` | 若 `mode == "APatch"`：`kptools -p` 把 `kpimg` 打进 kernel（基于上一步的 `array3`），校验 `KP1158` 魔数与官方补丁字段；`flag3 = true` |
| 11 | `:154-159` | 若 `flag3`：`hdr = copy(boot[0..4096])`，`u32LE(hdr,8) = array3.Length`；`boot′ = BH.A(oldBoot, hdr ‖ array3, "boot")`（§2.6 重签 boot 内嵌 vbmeta + footer）。`array3` = 还原后的原厂 kernel（LKM/GKI 场景）或 kptools 打过补丁的 kernel（APatch） |
| 12 | `:160` | `init_boot′ = BH.A(read(init_boot), P_1)`：LKM → 解压 ramdisk、CPIO 改 `init`→`init.real`+插入 `init`(ksuinit/sukiinit)+`kernelsu.ko`、按原压缩格式重压；APatch/GKI → 仅 CPIO 重序列化/重压（内容语义不变）。然后 §2.6 重签 init_boot 内嵌 vbmeta + footer |
| 13 | `:161-170` | `keyMap = flag3 ? {"boot": encode_avb_pubkey(testKey)} : null` —— **只有 boot 被重签时**才替换外层 vbmeta 的 chain 描述符公钥 |
| 14 | `:171-175` | `vbmeta′ = bg2.A({"init_boot": BH.a(init_boot′)}, keyMap)`：更新 init_boot hash 描述符 +（可选）boot chain 公钥，并整段重签（§2.3/§2.4）。**`bg2` 就是步骤 2 解析出的原厂 vbmeta（内存里的 Aux 已按 5/6/7 校验过）** |
| 15 | `:176-197` | 产物表：`boot→boot′`、`init_boot→init_boot′`、`vbmeta→vbmeta′`、`abl→ (flag ? 原ABL : test-abl.bin)`；按 `Bb.A(flag2, flag3)`（§3.5 表）过滤；写 `Stage\root_<名>.bin` 并记 SHA256 |
| 16 | `:198-202` | 合并字典 `merged = P_0 覆盖 changed`；`Bo.A(vbmeta′, TestKeyHash)`；`bg3 = Bg.a(vbmeta′)`；`bg3.A(merged, null)` + `bg3.A(merged)` 全量复验；`Bg.a(BH.A(boot最终)).A({boot:…}, null)` 复验 boot 内嵌 |
| 17 | `:203-208` | 写 `dynamic-build.json`（含输入/输出 SHA256、`StockKernelHash`、`firmware`、`legacy`、`是否写 abl`） |
| 18 | `Bj.cs:936-950` | 每个生成文件：长度必须 `== 分区 Count*4096`、SHA256 必须等于 build 记录值，否则 `生成镜像长度或 SHA256 不符：<分区>`；写盘后完整回读再比 SHA256（`现场 Root 完整回读不符，停止后续写入和启动：<分区>`） |

### 3.3 描述符处理矩阵（四代动态路线唯一会改的东西）

设原厂 top-level `vbmeta` 的描述符集合为（OS4 实测，普通官方固件同样结构）：

- tag=2 hash：`dtbo`、`init_boot`、`pvmfw`、`vendor_boot`
- tag=4 chain：`boot`、`recovery`、`vbmeta_system`
- （可能还有 tag=0 property / tag=1 hashtree / tag=3 cmdline —— 本流程不碰）

| 描述符 | 是否改 | 改什么 | 生效条件 |
|---|---|---|---|
| `init_boot`（tag=2） | **总是改** | `image_size = C`；`digest = SHA256(原salt‖新ramdisk内容)` | 每次 Root |
| `boot`（tag=4） | 条件改 | `public_key` 整段换成测试公钥 blob（1032 B，等长） | 仅 `flag3`（kernel 被替换/打补丁 → boot 重签） |
| `dtbo` / `vendor_boot` / `pvmfw`（tag=2） | **不改** | 原字节，digest/salt 原样 | 对应分区不写，故仍然有效 |
| `recovery` / `vbmeta_system`（tag=4） | **不改** | 原公钥/`rollback_index_location` 原样 | 分区不写，链仍成立 |
| 任何 tag 0/1/3 / 未知 tag | **不改** | 原字节 | — |
| Header（除 §2.4 覆盖的 Auth/Aux 字节外） | **不改** | `rollback_index`、`flags`、`release_string`、`public_key_metadata_*` 等原样 | — |

### 3.4 boot / init_boot 的“内容”到底怎么算

**boot（`BH.B`，`BH.cs:132-139`）**：只支持 Android boot image v4：
`magic "ANDROID!"@0`、`header_version u32LE@40 == 4`、`ramdisk_size u32LE@12 == 0`、
`signature_size u32LE@1580 == 0`（即无 boot signature）；page 固定 4096；kernel 从 4096 起、
长度 `u32LE@8`。否则 `暂不支持此 boot 格式`。

**init_boot（`BH.D`，`BH.cs:359-366`）**：同样 v4；要求 `magic`、`header_version==4`、
`kernel_size u32LE@8 == 0`；ramdisk 从 4096 起、长度 `u32LE@12`。否则 `暂不支持此 init_boot 格式`。
ramdisk 压缩格式：`1F 8B` = gzip；否则 `u32LE == 0x184C2102`（`407642370`）= LZ4 帧；
其他 → `暂不支持此 ramdisk 压缩格式`。

**新内容 P_1 的构造**：

| 镜像 | P_1 | 头部被改的字段 |
|---|---|---|
| boot（仅 flag3） | `copy(old[0..4096])` 后 **`u32LE@8 = patchedKernel.len`**，再拼 patched kernel | kernel_size@8 |
| init_boot（总是） | `copy(old[0..4096])` 后 **`u32LE@12 = newRamdisk.len`**，再拼新 ramdisk（LKM 为 ksuinit+ko 版；APatch/GKI 为同内容重压） | ramdisk_size@12 |

之后 §2.6 统一：`P_3 = round_up4096(P_1)` → 内嵌 vbmeta 的 tag=2 `image_size=P_3.len`、
`digest=SHA256(salt‖P_3)` → 重签 → 容量检查（`P_3.len + V ≤ 分区字节数 − 4096`）→ footer 更新。

> ⚠️坑：内嵌 vbmeta 的 salt 与外层 top-level vbmeta 同名描述符的 salt **各自独立**，本程序
> 不强制相等（原厂通常是同一次 `avbtool add_hash_footer` 生成，故相等；重签时各自沿用）。

### 3.5 目标分区写集与 ABL 文件选择（`Bb.A`，`BB.cs:174-200`）

`legacy = (固件版本 < 1.5.10.183)`（版本从指纹 `ZUXOS-1.5.10.xxx` 提取；见 `BB.cs:70-131`）。

| legacy | bootChanged(flag3) | 写集（每目标槽） | `abl` 字段内容 |
|---|---|---|---|
| false | 任意 | `boot, init_boot, vbmeta, abl` | `flag`(OS4) ? 原 ABL : `test-abl.bin` |
| true | false | `init_boot, vbmeta` | **不写**（原 ABL 保留） |
| true | true | `boot, init_boot, vbmeta` | **不写**（原 ABL 保留） |

写集还会被 `Bb.A(P_0.Slots, list, legacy, bootChanges)` 反查校验（分区名必须完全一致，
否则 `Root 写入分区与本次原系统签名分路不符。`）。`boot` 即使内容没变（LKM 且原 kernel 已匹配）
也会被写回（对非 legacy 而言）；legacy 分支则不写 boot。

### 3.6 链式 vbmeta（`vbmeta_system` / `vbmeta_vendor`）怎么处理

- 四代 top-level `vbmeta` 的 chain 描述符只有 `boot`、`recovery`、`vbmeta_system`（OS4 实测；
  普通官方固件同）。**没有 `vbmeta_vendor`**（该机型不用 vendor vbmeta 链）。
- `vbmeta_system` 分区：**从不修改、不重签、不重新生成**。外层 chain 描述符里的公钥 blob 也
  原样保留 → 其自身签名仍由设备启动链校验（ABL 负责）。
  - 唯一“读”它的是 `Bb.A(dict)`（`BB.cs:133-172`）：解析 `vbmeta_system` 的 property 描述符，
    要求恰好一个 `.fingerprint` 属性值匹配 `^Lenovo/TB322FC(?:[/_]|:)`，且提取出的版本号恰好
    等于本次识别的固件版本；否则 `签名系统指纹不属于四代原系统。` /
    `Android 识别版本与所选槽位的签名系统版本不符；未开始刷写。`
  - OS4 移植包：`BN.A(dict)` 会额外把 `vbmeta_system` 整个文件长度+SHA256 与
    `root_hyperos4.json` 白名单比对（`OS4 实际启动链不匹配：vbmeta_system，未授权刷写。`）。
- `boot` 是 chain 分区：若重签 boot（flag3），必须同时把外层 chain 描述符的公钥换成测试公钥
  blob（§3.2 步骤 13/14）；若没重签 boot，则 chain 描述符保持原厂公钥（boot 原文件签名仍有效）。
- `recovery` 是 chain 分区但不改 → 描述符不动。

### 3.7 rollback index / flags 处理

| 字段 | 行为 |
|---|---|
| Header `rollback_index`（u64BE@112） | 原样保留；OS4 分支要求原厂 vbmeta 该值为 0（否则 `OS4 配套 vbmeta 的完整启动链描述符不匹配。` 之外的路径也不通过） |
| Header `flags`（u32BE@120） | 原样保留；OS4 分支要求 0 |
| Header `rollback_index_location`（u32BE@124） | 原样保留（顶层常见 0） |
| chain 描述符 `rollback_index_location`（u32BE@16） | 原样保留（boot 换公钥时也不动） |
| 反回滚语义 | 本程序从不“提升”任何 rollback 值，也不写 NVRAM；新 vbmeta 的 rollback_index 与原厂相同 → 不会被 bootloader 以回滚为由拒绝 |

### 3.8 预生成 profile 路线（B）的 AVB 事实（用于交叉验证 C++ 实现）

`root_profiles.json` 里每个可用 profile（如 `z259_ksu330`、`z358_apatch`、`hyper4_ksu330`）
的 `files[]` 给出 `{name,length,sha256}`，其中：

| 观测 | 值 | 含义 |
|---|---|---|
| `public_key_sha256`（部分条目） | `7728e30f…` | profile 里的 vbmeta 由 AOSP 测试私钥重签 |
| `RSA_signature_valid` | `true` | vbmeta RSA 签名自洽 |
| `top_and_footer_hash_match` | `true` | top-level vbmeta 的 init_boot 描述符/内嵌 footer 与 init_boot 一致 |
| `other_vbmeta_descriptors_preserved` | `true` | 除目标描述符外，其余描述符原样保留（印证 §3.3） |
| vbmeta 文件长度 | `.259`=12288，`.358`=65536，通用 ColorOS6=8896，OS4=6912 | **= 原厂 vbmeta 文件长度**（重签不改变长度，Tail 零填充保留） |
| init_boot / boot 文件长度 | 8,388,608 / 100,663,296 | = 分区字节数（footer 在分区末尾） |
| LKM profile 的 boot.img | 与原厂 boot **同 SHA256**（如 `z259_ksu330` boot = 原厂 `b428a31d…`） | LKM 不改 kernel，boot 只是原样回写 |
| APatch/GKI profile 的 boot.img | 预热补丁/GKI 内核版 | kernel 被替换 → boot 重签 → vbmeta 的 boot chain 公钥=测试密钥 |
| LKM 的 init_boot.img | 与 restore 版不同 | ramdisk 被替换（ksuinit/ko）后重签 |
| `z259_sukigki` 与 `z259_apatch` 的 vbmeta SHA256 | **相同**（`3c1a397d…`） | 两者 boot 不同但都是 chain（无 digest），init_boot 内容相同 → top vbmeta 只差签名 |

预生成刷写（`A\aX.cs`）的 AVB 相关行为：
- “固定第六版”（`official_1.5.10.259` 专用路径，`aX.cs:390-522`）：只写 `init_boot_a` + `vbmeta_a`；
  写前把 `vbmeta` 工作副本 `Array.Resize(…, 65536)`（**零填充到分区尺寸**）后校验大小/SHA256；
  其余 5 个启动链分区（`boot/abl/vendor_boot/vbmeta_system/recovery`）回读后与整包/内置
  `manifest.files` 的 SHA256 比对（日志 `现有启动链匹配原包：<名>`），不一致即停。
- 通用 profile 路径（`aX.cs:621-869`）：对 `system.compatible[]` 的 `_a`（或 `_b`）分区逐字节
  **白名单校验**（长度 + SHA256，见 §5.3），不解析 AVB；目标文件 `SetLength(分区字节数)` 零填充；
  若设备当前 `abl_a` 的 SHA256 == profile 的 `abl`（test-abl）则从写集移除（“配套 ABL 已匹配”）；
  OS4 移植包若当前 ABL 不匹配 → `HyperOS4 v1 必须保留该移植包的配套 ABL；现有 ABL 不匹配，已停止写入。`
---

## 4. ABL 兼容性判定（四代免解 BL 的关键安全闸）

### 4.1 背景：ABL 与两种信任锚

- `abl` 分区 = 1 MiB 的 Qualcomm ELF32 签名镜像（PBL→XBL→ABL 安全启动链的一环）。
  它的 **ELF 头/平台元数据/中间证书/根证书** 由联想（Lenovo/Elden 平台）根证书链固定，
  改这些字段会导致设备无法启动（PBL 校验失败）。能被改的只有“载荷”（ABL 程序本体）。
- `test-abl.bin` = 与目标固件**同平台签名**、但载荷被改造的 ABL；用途：让后续 `vbmeta`
  可以用 AOSP 测试私钥（`7728e30f…`）签名而被接受。
- 四代固件分水岭 `1.5.10.183`（`Bb.Legacy` 阈值）恰好对应“原厂 AVB 信任锚”的切换：
  - **legacy（< 1.5.10.183，如 .063/.117）**：原厂 boot/recovery 就是 AOSP 测试密钥签的
    （`root_stock_systems.json` 的 `chain_checks`：`boot`/`recovery` key_sha256 =
    `7728e30f…`），所以**保留原 ABL** 即可用同一把测试私钥重签。
  - **新版（≥ 1.5.10.183，如 .229/.259/.358）**：原厂改用联想 OEM 密钥
    （`chain_checks`：`7b34b551…`），必须换 `test-abl.bin` 才能接受测试密钥链。
  - **OS4 移植包**：ABL 是 `64fbd81f…`（“动态 ABL”，本身已按测试密钥链工作），保留原 ABL，
    但要求 vbmeta 已是测试密钥签名并校验整条 OS4 链。
- `test-abl.bin` 的 sha256 `c086aba5…` 本身也出现在 `dynamic_trust.json` 白名单里
  （即“已经是配套 ABL”）。

> 以上“legacy/新版为何这样处理”是从 `root_stock_systems.json` 的 chain_checks 与
> `Bb.Legacy` 阈值推断出的**机制解释**；工具代码本身只按 §4.2 的判定表执行，不需要知道原因。
> `test-abl.bin` 具体改了 ABL 的哪段载荷，程序不解析/不校验（只做平台证明），本文也不展开。

### 4.2 判定顺序（`BJ.cs:74-99` 精确复刻）

```
flag  = BN.A(P_0["abl"])                      // 该文件 sha256 == DynamicAblHash(64fbd81f…)
flag2 = (P_4 != null && P_4.Legacy)           // P_4 = Bb（原系统签名上下文）

if (P_4 != null) {
    if (flag) throw "原系统识别与 OS4 启动链冲突，停止自动签名。"
    P_4.A(P_0);                               // vbmeta_system 指纹/版本校验（§5.1）
}

if (flag) {                                   // 分支①：OS4 动态 ABL
    if (keyHash != TestKeyHash)
        throw "OS4 ABL 与现有 AVB 公钥不匹配，停止修补。"
    BN.a(P_0);                                // 六分区字节白名单；其中 vendor_boot 会触发私有全链证明（§5.2）
}
else if (!flag2
         && !dynamic_trust.abl_sha256.Contains(sha256(P_0["abl"]))
         && !BK.A(P_0) && !Bk.A(P_0)) {       // 分支②：不是 legacy 且 ABL 不在任何白名单
    if (P_4 == null)
        throw "当前 ABL 的签名/回滚兼容性未验证，不能自动套用免解 BL 路线。"
    BC.A(P_0["abl"], BG.A("test-abl.bin"));   // 平台证明（§4.5）
}
// 分支③：其余情况（legacy / ABL 命中 dynamic_trust / BK / Bk）不做额外 ABL 校验
```

补充（执行器 `Bj.A` 在调用 `BJ.A` **之前**还有两处 OS4 前置，见 `BJ.cs:924-934`）：
- 移植系统（`RequiresHyperOs4Proof == true`，即 identity 不受支持的四代/移植包）：
  `!BN.A(abl)` → 抛 `移植系统实际 ABL 不属于已核验 OS4；未授权刷写。`
- 若 `BN.A(abl)`：额外提取 `pvmfw_<槽>` 分区，并先调用一次 `BN.a(dict)`（六分区白名单，含 pvmfw）；
  随后 `BJ.A` 内部再调用一次 `BN.a(P_0)`（幂等）。

随后产物表固定写：`abl = flag ? read(P_0["abl"]) : read(test-abl.bin)`，
再由写集过滤（§3.5）决定是否真的写 `abl_<槽>`。

### 4.3 决策表（ABL 处理全集）

| `flag`(OS4) | legacy | ABL 命中 `dynamic_trust`/`BK`/`Bk` | `P_4`(原系统) | 结果 |
|---|---|---|---|---|
| 是 | 否（P_4 必为 null，否则先抛冲突） | — | null | **保留原 ABL**（写回原字节）+ 必须 `keyHash==TEST` + `BN.a` 六分区白名单 |
| 否 | 是 | 任意（跳过检查） | 非 null | **不动 ABL**（写集不含 abl） |
| 否 | 否 | 是 | 任意（含 null） | **写 `test-abl.bin`**，无需平台证明 |
| 否 | 否 | 否 | 非 null | `BC.A(原ABL, test-abl.bin)` 平台证明通过 → **写 `test-abl.bin`**；失败 → 抛 `ABL …不一致` |
| 否 | 否 | 否 | null | 抛 `当前 ABL 的签名/回滚兼容性未验证，不能自动套用免解 BL 路线。`（不写） |

补充判定：
- `BK.A(dict)`：要求 `abl` 长度 1048576 且 sha256 = `bae0d9fe…` **且** `vbmeta_system` 长度 65536
  且 sha256 = `91cc44a5…`（两者同时命中才算；任一不满足返回 false，不报错）。
- `Bk.A(dict)`：同理，`abl`=`811489f0…` 且 `vbmeta_system`=`5d71d9f1…`。
- 两个成对白名单是**旧版原系统的硬编码组合**（`BK.cs:17-52`），内容不在任何 JSON 里；
  无法从资源反推对应固件版本，照抄常数即可。
- `dynamic_trust.json`（完整常数，照抄）：

```json
{"abl_sha256":[
  "e7062378a1fe977df95341e5d3023dd510cffb283b11902a7cdbe74ba3e43885",
  "890fbb34a96ada40fd02539dacaa63ea9e2bfeba922cf49968f480582541b172",
  "c086aba52332a213256f5234a332e37eb3437a2ced1f3fbe75bde1847b1f865a"]}
```

  其中 `e7062378…` = .259 原厂 ABL、`890fbb34…` = .358 原厂 ABL（`root_profiles` 的
  `restore_official_1.5.10.259/358` 里 abl 的 sha256 可证），`c086aba5…` = `test-abl.bin`。

### 4.4 ABL 签名容器格式（`BC.A(string)`，`BC.cs:304-376`）——必须能解析才能做平台证明

> 该格式是 Qualcomm 的“ELF32 + hash segment + ECDSA 证书链”签名镜像（联想定制证书链）。
> 程序的解析是**白名单式硬校验**：字段布局必须与 `test-abl.bin` 完全同构，否则直接判“未适配”。
> 以下偏移/期望值均以 `test-abl.bin` 实测标注；C++ 实现必须同时接受“任意原厂 ABL”作为被比较方，
> 因此**不能把 test-abl 的哈希写死到解析里**，只能写死结构常量（如 `e_phoff==52`）。

文件级：
1. `len == 1048576`；`data[0..7) == 7F 45 4C 46 01 01 01`（ELF32/LE/version1）；否则
   `ABL 不属于已核验的 ELF32 三段格式。`
2. `u32LE@28 == 52`（e_phoff）、`u16LE@42 == 32`（e_phentsize）、`u16LE@44 == 3`（e_phnum）。
3. 3 个程序头，每个 8 个 `u32LE`，起点 `52 + i*32`。逐字期望（`w0..w7` 为原始 32 位字）：

| 程序头 | 期望（原始字） | test-abl 实测 |
|---|---|---|
| `ph0` | `w0=0, w1=0, w4=148, w6=117440512(0x07000000)` | `[0,0,0,0,148,0,117440512,0]` |
| `ph1` | `w0=1, w1=4096, w2=w3=2678063104(0x9FA00000), w4==w5!=0, w6=7, w7=4096` | `[1,4096,2678063104,2678063104,233472,233472,7,4096]` |
| `ph2` | `w0=0, w6=33554432(0x02000000), w1 % 4096==0, ph1.w1+ph1.w4 <= ph2.w1` | `[0,237568,0,0,3896,3896,33554432,4096]` |

  （字段名按标准 ELF32 程序头：`p_type,p_offset,p_vaddr,p_paddr,p_filesz,p_memsz,p_flags,p_align`；
  本机型期望值是 Qualcomm/联想特有常量，**按原始字比较**最稳。）
4. `a2 = ph2.w1`（=237568）、`num = a2 + ph2.w4`（=241464）；`data[num .. 1048576)` 必须全 0，
   否则 `ABL 签名区或分区填充无效。`
5. 在 `a2` 处读 10 个 `u32LE`：`[0]=0, [1]=7, [2]=24, [3]=0, [4]=224, [5]=144, [6]=0, [7]=0,
   [8]∈[72,128], [9]≤65536`，否则 `ABL 签名元数据格式未适配。`
6. 导出偏移（**这四个偏移量是后续所有段比较的基础**）：

```
num2 = a2 + 40 + hdr[2] + hdr[3] + hdr[4]     // = a2 + 288 = 237856  「平台元数据」结束/哈希表起点
num3 = num2 + 144                             // = 238000             「ECDSA 签名区」起点
num4 = num3 + hdr[8]                          // = 238104  (+104)     「证书链」起点
num  = num4 + hdr[9]                          // = 241464  (+3360)    本段结束（= a2+ph2.w4）
```

7. `data[num2 .. num2+48)` = `SHA384(data[0..148))`（ELF 头 148 B = 52 头 + 3*32 程序头）；
   不符 → `ABL ELF 头哈希不符。`
8. `data[num2+48 .. num2+96)` = `SHA384(data[4096 .. 4096+ph1.w4))`（载荷）；
   不符 → `ABL 载荷哈希不符。`
9. `data[num2+96 .. num2+144)` 必须全 0 → 否则 `ABL 哈希段占位不符。`
10. 签名区 `[num3, num4)`：先是一个 DER `SEQUENCE`（= ECDSA 签名 `{r,s}`），其后的字节到 `num4`
    必须全 0（`ABL 签名填充无效。`）。
11. 证书链 `[num4, num)`：连续 3 个 DER `SEQUENCE`（X.509 证书），最后一个证书结束到 `num`
    之间必须全 `0xFF`；否则 `ABL 证书链格式无效。` / `ABL 证书链填充无效。`
12. 证书链校验（`BC.cs:146-302`）：
    - 结构：`cert = SEQ{ tbsCertificate, signatureAlgorithm, signature BIT STRING }`；
      `tbs` 字段索引按 DER 顺序（`[0]` 可能是 `[0]` version 显式标签，则后续索引 +1）。
    - `issuer(cert0) == subject(cert1)`、`issuer(cert1) == subject(cert2)`、`cert2` 自签，
      **按 DER 原始字节比较**；不符 → `ABL 证书颁发者不匹配。`
    - `cert0.signatureAlgorithm` 的 OID 必须是
      `1.2.840.10045.4.3.3`（ecdsa-with-SHA384，字节 `2A 86 48 CE 3D 04 03 03`）或
      `1.2.840.10045.4.3.2`（ecdsa-with-SHA256）；否则 `ABL 证书签名算法无效。` /
      `ABL 证书签名算法未适配。`
    - 每张证书用**父证书公钥**验签（`cert0`←`cert1`、`cert1`←`cert2`、`cert2`←自身）；
      失败 → `ABL 原始签名校验失败。`
    - 证书公钥 = `SubjectPublicKeyInfo`：算法 OID 必须 `1.2.840.10045.2.1`（ecPublicKey），
      曲线 OID 为 `secp384r1`（`2B 81 04 00 22`，坐标 48 B）或 `prime256v1`
      （`2A 86 48 CE 3D 03 01 07`，坐标 32 B）；BIT STRING 内容 = `00 04 ‖ X ‖ Y`；否则
      `ABL ECC 公钥结构无效。` / `ABL ECC 公钥算法不支持。` / `ABL ECC 曲线未适配。` /
      `ABL ECC 公钥长度不符。`
13. `cert0` 公钥对 `data[a2 .. num3)`（= 平台元数据 288 B + 哈希表 144 B = 432 B）做
    **ECDSA 验签**，算法**硬编码 SHA-384**（`BC.cs:370` 传 `CngAlgorithm.Sha384`，不读证书 OID），
    签名值取 `[num3, num4)` 的 DER `{r,s}`；失败 → `ABL 原始签名校验失败。`
14. 返回三元组：

```
Header      = data[0 .. 52)          // 只比 52 字节（ELF 头）
Metadata    = data[a2 .. num2)       // 288 B：平台/回滚元数据（40 B 头 + 248 B 体，语义不解析）
Certificates= [cert0_raw, cert1_raw, cert2_raw]   // 原始 DER 字节
```

**test-abl.bin 实测锚点**（可用于 C++ 单测）：

| 项 | 值 |
|---|---|
| 文件 sha256 | `c086aba52332a213256f5234a332e37eb3437a2ced1f3fbe75bde1847b1f865a` |
| `Header[0..52)` | `7f454c4601010100000000000000000002002800010000000000a09f340000000000000000000000340020000300000000000000` |
| `Header` sha256 | `54a3424e2c7263ac361526af539ba17cec26a59ebc9176eff6f18218985c3762` |
| `Metadata` sha256 | `09399dd405b03ab6a05d6df8e28ab9b3f1adcb76f996a0c7ce3ebfd2600261a3` |
| `Metadata` 10 个 u32LE | `[0, 7, 24, 0, 224, 144, 0, 0, 104, 3360]` |
| `a2/num2/num3/num4/num` | `237568 / 237856 / 238000 / 238104 / 241464` |
| 载荷区 | `data[4096..237568)`，sha256 `40b56bc2a97be39ff6945c3e712d4ffbd25b10ed68ce6d3027f3a39dcc701503` |
| cert 长度 | `[549, 627, 636]` |
| cert0/1/2 sha256 | `d487cb2294f058d3620903f0aacc91d63e2ee25c6e7b2acbdd5e3692cf986240` / `6c39f3643dda3266b9273a8ff890c52b0c81b9859e2a103a274bc02a9c42d57a` / `3158511bf1c80f70e5c9e55a1c32a0cdd84e6ccbbd616879f4c7b5c17f5a42bd` |
| 证书 Subject（观察） | cert0 含 `Elden Attestation CA1` / `LENOVO`；cert1 含 `Lenovo Root CA1`/`Elden Root CA1`；cert2 = `Lenovo Root CA1` 自签 |

### 4.5 平台证明（`BC.A(设备abl, test-abl.bin)`，`BC.cs:378-386`）

把两个文件分别按 §4.4 完整解析（各自必须通过全部结构与签名校验），然后**按顺序**比较：

| # | 比较对象 | 失败文案 |
|---|---|---|
| 1 | `Header`（前 52 字节）逐字节相等 | `ABL ELF 平台头与配套引导不一致。` |
| 2 | `Metadata`（288 字节）逐字节相等 | `ABL 签名平台/回滚元数据与配套引导不一致。` |
| 3 | `Certificates[1]`（中间证书）原始 DER 相等 | `ABL 中间证书不属于已核验平台。` |
| 4 | `Certificates[2]`（根证书）原始 DER 相等 | `ABL 根证书不属于已核验平台。` |

注意：
- **叶证书 `cert[0]` 不比较**（每版 ABL 的叶证书/公钥可以不同，这正是“同平台不同构建”的空间）。
- `Metadata` 中含回滚/版本类字段，逐字节比较意味着**只接受与 test-abl 完全同平台同版本的 ABL**；
  .259/.358 原厂 ABL（`e7062378`/`890fbb34`）显然 Metadata 不同，所以它们只能走
  `dynamic_trust` 白名单（§4.3），而不是这条证明。
- 该证明只在“非 legacy、非 OS4、ABL 不在任何白名单、且能识别原系统版本（`P_4 != null`）”时执行；
  即典型的 `.229/.117/.063 等原始固件`（其中 .117/.063 是 legacy，实际只会是 .229 之类新版走这里）。

### 4.6 ABL 相关的错误文案总表

| 阶段 | 文案 |
|---|---|
| 解析 | `ABL 不属于已核验的 ELF32 三段格式。` / `ABL 平台段布局未适配。` / `ABL 签名元数据格式未适配。` / `ABL 签名区或分区填充无效。` / `ABL ELF 头哈希不符。` / `ABL 载荷哈希不符。` / `ABL 哈希段占位不符。` / `ABL 证书链格式无效。` / `ABL 证书链填充无效。` / `ABL 签名填充无效。` / `ABL 证书结构无效。` / `ABL DER 数据不完整。` / `ABL DER 长度无效。` / `ABL DER 长度非规范。` 等（§5.6 全表） |
| 证书/签名 | `ABL 证书颁发者不匹配。` / `ABL 证书签名算法无效。` / `ABL 证书签名算法未适配。` / `ABL 原始签名校验失败。` / `ABL ECC 公钥结构无效。` / `ABL ECC 公钥算法不支持。` / `ABL ECC 曲线未适配。` / `ABL ECC 公钥长度不符。` / `ABL ECDSA 签名无效。` / `ABL ECDSA 整数无效。` / `ABL ECDSA 整数非规范。` / `ABL ECDSA 整数过长。` |
| 平台证明 | `ABL ELF 平台头与配套引导不一致。` / `ABL 签名平台/回滚元数据与配套引导不一致。` / `ABL 中间证书不属于已核验平台。` / `ABL 根证书不属于已核验平台。` |
| 决策 | `原系统识别与 OS4 启动链冲突，停止自动签名。` / `OS4 ABL 与现有 AVB 公钥不匹配，停止修补。` / `当前 ABL 的签名/回滚兼容性未验证，不能自动套用免解 BL 路线。` / `移植系统实际 ABL 不属于已核验 OS4；未授权刷写。` / `HyperOS4 v1 必须保留该移植包的配套 ABL；现有 ABL 不匹配，已停止写入。` |

### 4.7 C++ 实现建议（ABL 路径）

- 该路径触发概率低（只有非白名单、非 legacy、可识别原系统的 `.229` 类固件），但**不能省**：
  缺它会退化成“无验证直接换 ABL”，对未验证固件有变砖风险。
- 现有 C++ 工程默认用 Windows CNG（`bcrypt`）做 SHA-256/HMAC，静态构建可丢 OpenSSL。
  ABL 需要 **SHA-384 + ECDSA P-256/P-384 验签**：
  - CNG 方案：`BCryptOpenAlgorithmProvider(BCRYPT_SHA384_ALGORITHM)` 算 SHA-384；
    `BCryptImportKeyPair(BCRYPT_ECCPUBLIC_BLOB)` + `BCryptVerifySignature`（`BCRYPT_ECDSA_P256_ALGORITHM` /
    `BCRYPT_ECDSA_P384_ALGORITHM`）验 ECDSA；只需自写最小 DER 解析（`SEQUENCE/INTEGER/BIT STRING/
    OID/AlgorithmIdentifier`，约 200 行，与 §4.4 的 DER 规则一致）。
  - 或 OpenSSL：`ECDSA_verify` + `d2i_X509`；但会拉入 libcrypto，和当前“静态构建丢 OpenSSL”的取舍冲突。
- 建议把 CNG 方案作为主实现（零新增依赖）；用 `test-abl.bin` 做自测：
  解析成功、`cert[1]/cert[2]` 的 sha256 等于 §4.4 锚点、用**它自己**与自己做平台证明应通过
  （`BC.A(test-abl, test-abl)` 恒等通过——可用于回归）。
- 简化实现（可接受的降级）：完整结构校验（§4.4 步 1–9、11 的边界）+ 证书链摘要比较（步 12 的
  issuer/subject 相等 + 自签），而**跳过 ECDSA 验签**——风险是接受被篡改的 ABL；若这样做，
  必须在注释里标明，并保留“最终仍会写 test-abl.bin，原 ABL 只用于平台字段比较”的语义。
  **推荐仍然做完整验签**（CNG 成本不高）。

---

## 5. 校验细节（对实际设备的 vbmeta / boot / init_boot / ABL 做哪些检查）

### 5.1 现场动态路线（`BJ.A` + `Bj.A`）——按执行顺序

| # | 检查 | 公式/规则 | 失败文案 |
|---|---|---|---|
| 1 | 动态工具完整性 | `dynamic_root_tools.json` 13 项：文件存在、length、sha256 全等 | `内置动态 Root 工具缺失或损坏：<名>` |
| 2 | 现有 vbmeta 公钥归属 | `keyHash = SHA256(Aux[public_key_offset, public_key_size])`；必须 ∈ {OEM, TEST} | `现有 AVB 公钥不属于已核验的底层，停止修补` |
| 3 | 现有 vbmeta 自身验签 | `Bo.A(vbmeta, keyHash)`：结构（§1.1）→ 公钥 blob SHA256 == keyHash → `alg∈{1,2}` → 公钥长度/位数 → `h=SHA256(Header‖Aux)` 等于 Auth[hash_offset] → RSA PKCS#1v1.5 验签 | `启动链公钥不匹配` / `AVB 格式不支持` / `AVB 摘要不一致` / `AVB RSA 签名无效` |
| 4 | 所有 hash 描述符 × 实际分区 | 对每个 tag=2：`name` 必须在本轮提取文件字典中（缺 → `启动链哈希缺少输入分区：<名>`）；`SHA256(salt‖file[0..image_size)) == digest`（不符 → `整包 AVB 哈希与基准不一致：<名>`） | 见左 |
| 5 | 所有 chain 描述符 × 实际分区 | 对每个 tag=4：`name` 分区文件必须存在（缺 → `启动链缺少输入分区：<名>`）；解析该分区内嵌 vbmeta 取公钥 blob，其 SHA256 必须 == 描述符里 public_key 的 SHA256（不符 → `启动链公钥不匹配`） | 见左 |
| 6 | boot / recovery 内嵌 vbmeta 自洽 | `Bg.a(BH.A(file)).A({name:file}, null)`：内嵌 hash 描述符的 `image_size/salt/digest` 与文件内容一致 | `整包 AVB 哈希与基准不一致：<名>` |
| 7 | 原系统签名上下文（可选 `P_4 != null`） | 解析 `vbmeta_system` 的 tag=0 property：必须存在 `.fingerprint` 属性且值匹配 `^Lenovo/TB322FC(?:[/_:])`；提取 `ZUXOS-x.x.x.x` 版本必须**恰好一个**且等于识别固件版本 | `原系统签名缺少 vbmeta_system。` / `系统签名属性长度无效。` / `签名系统指纹不属于四代原系统。` / `Android 识别版本与所选槽位的签名系统版本不符；未开始刷写。` |
| 8 | OS4 证明（仅 `flag`） | 见 §5.2 | 见 §5.2 |
| 9 | 内核匹配/还原 | `kernel = BH.B(boot)`；sha256 必须 == `StockKernelHash`（否则先 kptools 反向还原 + `dynamic_restore.json` 44 字节补丁核对） | `实际内核二进制与内置驱动未验证匹配，停止修补；没有按版本名称猜测。` / `APatch 还原后的原始内核未匹配，停止操作` / `内核精确还原记录不一致` |
| 10 | 生成后自检 | `Bo.A(vbmeta′, TestKeyHash)`；`bg3.A(merged,null)` 全 hash 描述符；`bg3.A(merged)` 全 chain；`Bg.a(BH.A(boot最终))` 自洽；每个产物 `len == Count*4096` 且 sha256 == build 记录 | `启动链公钥不匹配` / `生成镜像长度或 SHA256 不符：<分区>` |
| 11 | 写前/写后 | 生成文件 SHA256 复算；EDL 写入；完整回读长度+sha256 全部核对；GPT 布局与 A/B 一致性 | `生成镜像在核验后发生变化：<分区>` / `现场 Root 完整回读不符，停止后续写入和启动：<分区>` |
| 12 | 槽位一致性（A/B） | 读 `vbmeta_system_a` 与 `vbmeta_system_b` 的 SHA256，必须相等 | `A/B 底层系统不同，所选槽位不属于当前系统；未写入 Root。` |

**明确没有做的检查**（避免 C++ “补检查”后行为不一致）：
- 不校验 `required_libavb_version_*`、`release_string`、`public_key_metadata_*` 内容；
- 不校验 tag=1 hashtree / tag=3 cmdline 的语义（只按 TLV 跳过）；
- 不验证 top-level vbmeta 之外的“分区内嵌 vbmeta”的 RSA 签名（boot/recovery 内嵌只查 hash 描述符
  自洽与 chain 公钥哈希，未验其 RSA 签名；boot 若被重签则由外层 chain 公钥兜底）；
- 不比较原厂 `vbmeta_system` 自身签名（由设备启动链负责；只有 OS4/整包路线做字节白名单）。

### 5.2 OS4 完整链证明（私有 `BN.A(dict)`，`BN.cs:69-116`，由 `BN.a` 惰性触发）

触发链（精确）：
1. `BJ.A` 的 `flag`（OS4）分支要求 `keyHash == TestKeyHash`，然后调用 `BN.a(P_0)`；
2. `BN.a(dict)` 是六分区字节白名单，逐个检查 `{abl, vbmeta_system, vendor_boot, recovery, dtbo, pvmfw}`；
   轮到 `vendor_boot` 时执行 `if (name == "vendor_boot" && BN.A(dict)) continue;`
   —— 这里的 `BN.A(dict)` 就是私有全链证明；**只有** `vendor_boot` 的 `sha256 == 311cbe47…`
   （OwnerVendorHash）时才会真正进入下面的深校验，否则它立刻返回 false，退回普通白名单比对。
3. 移植系统（`RequiresHyperOs4Proof == true`）在执行器里先要求 `BN.A(abl)`（ABL 哈希判定），
   然后额外提取 `pvmfw` 并调用 `BN.a(dict)`。

私有 `BN.A(dict)` 的检查顺序（触发后）：

| 序 | 检查 | 失败文案 |
|---|---|---|
| 1 | `vendor_boot` 存在、`len == 100663296`、sha256 == `311cbe47…`（OwnerVendorHash）；不满足则直接返回 false（不抛错） | —（布尔返回） |
| 2 | `vbmeta` 文件存在 | `OS4 底层核验缺少分区：vbmeta` |
| 3 | `Bo.A(vendor_boot, TestKeyHash)` **且** `Bo.A(vbmeta, TestKeyHash)`（两者都必须 AOSP 测试密钥签名） | `启动链公钥不匹配` / `AVB RSA 签名无效` / `AVB 格式不支持` |
| 4 | 解析 vendor_boot 内嵌 vbmeta，并用其 `vendor_boot` hash 描述符校验 vendor_boot 文件内容 | `整包 AVB 哈希与基准不一致：vendor_boot` |
| 5 | 解析 `vbmeta`（裸分区）：`u64BE(Header,112) rollback_index == 0` 且 `u32BE(Header,120) flags == 0`；hash 描述符名排序恰为 `{dtbo, init_boot, pvmfw, vendor_boot}`；chain 描述符名排序恰为 `{boot, recovery, vbmeta_system}` | `OS4 配套 vbmeta 的完整启动链描述符不匹配。` |
| 6 | vbmeta 中 `vendor_boot` 的 hash 描述符**整段 TLV 原始字节**与 vendor_boot 内嵌 vbmeta 里唯一的 hash 描述符逐字节相等（`image_size/salt/digest/名字/长度` 全同） | `OS4 配套 vbmeta 与实际 vendor_boot 描述符不一致。` |
| 7 | `chain.A(dict, null)`：vbmeta 的所有 hash 描述符 × 实际文件（dtbo/init_boot/pvmfw/vendor_boot） | `整包 AVB 哈希与基准不一致：<名>` |
| 8 | `chain.A(dict)`：所有 chain 描述符 × 实际分区（boot/recovery/vbmeta_system），各自内嵌 vbmeta 公钥 blob 的 SHA256 == 描述符公钥 SHA256 | `启动链公钥不匹配` |
| 9 | 返回 true → 调用方 `BN.a` 跳过 vendor_boot 的白名单比对；随后 `BN.a` 继续对 `{abl, vbmeta_system, recovery, dtbo, pvmfw}` 做字节白名单：每项必须存在（缺 → `OS4 底层核验缺少分区：<名>`），且 `root_hyperos4.json` 的 `compatible[<分区>_a].allowed[]` 中存在一项满足 `len == allowed.length`（或 `len == 分区 Count*4096`）且 `SHA256(file[0..allowed.length)) == allowed.sha256` | `OS4 实际启动链不匹配：<名>，未授权刷写。` |
| 10 | `root_hyperos4.json` 元数据自检（`BN.a` 开头调用 `BN.A()`）：`id=="hyperos4v1"`、`profile_ids.Length==5`、`compatible.Length==9` 且分区名去重 9 个 | `HyperOS4 v1 启动链元数据不完整。` |


OS4 白名单实测值（`root_hyperos4.json` compatible，动态路线只用其中 6 个分区）：

| 分区 | allowed 文件名 | 长度 | sha256 |
|---|---|---|---|
| `abl_a` | `root_profiles/hyperos4v1/source/abl.img` | 1048576 | `64fbd81f56e466802ff388ce064ac25cd13352d8bda93efae061a295bf774d84` |
| `vendor_boot_a` | `hyperos4_source/vendor_boot.img` | 100663296 | `61551e9ddd53f733b0ab778fe263b3f6b6215010294995b463da98c824ab6896` |
| `vbmeta_system_a` | `hyperos4_source/vbmeta_system.img` | 1920 | `1872522c3a1d018d7e4cc476a0f9bc0a5c164b01ae0fc452f8d7bd3eba8dbbb8` |
| `recovery_a` | `hyperos4_source/recovery.img` | 104857600 | `7eacea03d6847e159632ff2f09de3161fbb6801b4c0bec733ca315312345b3f4` |
| `dtbo_a` | `hyperos4_source/dtbo.img` | 33554432 | `d50e710b4748343bfe69714c5fa90cc6277f88b80104bd122f84fc1472157a71` |
| `pvmfw_a` | `hyperos4_source/pvmfw.img` | 1048576 | `f29d5f852e2dae0907f7a6cb300ee5f8bda8cfb14e0f53c719665c89ef432571` |
| `boot_a`/`init_boot_a`/`vbmeta_a` | （仅预生成 profile 路线使用；动态路线不校验） | | |

> OS4 的 `vbmeta` 实测文件长度 = 6912（= 256 Header + 576 Auth + 6080 Aux），
> `vbmeta_system` 文件长度 = 1920（>= 实际 vbmeta 段 + 尾部），二者都由测试密钥签名。

### 5.3 整包 / 预生成路线对“原厂启动链”的检查（`A\aZ.cs`，`root_stock_systems.json`）

从**完整刷机包**里挑出 8 个分区的 A 槽镜像（`boot, init_boot, vbmeta, abl, vendor_boot,
vbmeta_system, recovery, dtbo`），然后：

1. **基准镜像前缀比对**：对 `root_stock_systems.json[system_id].inputs` 的每项
   `{name,length,sha256}`：文件前 `length` 字节的 SHA256 必须相等，且其后到文件末尾必须全 0；
   否则 `整包中的 <name> 不匹配本次提供的基准镜像，未连接或写入设备。` / `镜像尾部不是零填充：<name>`。
   （这也是原厂 `vbmeta.img` 只有 12288 B、而分区 65536 B 时能对齐的原因。）
2. **hash 描述符校验**（`hash_checks[]`：`partition,image_size,hash_algorithm,salt,digest`）：
   `Bo.A(file, Bn)`：`SHA256(salt‖file[0..image_size)) == digest`；不符
   `整包 AVB 哈希与基准不一致：<分区>`。
3. **chain 公钥校验**（`chain_checks[]`：`partition,key_sha256`）：
   `Bo.A(file, key_sha256)`：对该分区做完整 AVB 验签（footer/裸 vbmeta 两种入口），
   要求其内嵌 vbmeta 公钥 blob 的 SHA256 == 期望值；否则各类 AVB 错误文案。
4. `az` 还会为当前系统构建 `compatible` 允许集（原包镜像 + 候选 profile 镜像的 length+sha256），
   供后续 `aX` 的“现有启动链字节白名单”使用。

`root_stock_systems.json` 实测数据（4 条，全部固件）：

| system_id | inputs（name/len/sha256 前缀） | hash_checks | chain_checks（key_sha256） |
|---|---|---|---|
| `official_1.5.10.229` | boot 100663296 `e6352a26…`；init_boot 8388608 `5f20a1de…`；vbmeta 12288 `620485ae…` | dtbo 23347019 `84351940…`→`d21b633a…`；vendor_boot 15155200 同 salt→`36f62202…` | boot/recovery/vbmeta_system = `7b34b551…`（OEM） |
| `official_1.5.10.117` | boot 100663296 `5c7a1ef1…`；init_boot 8388608 `542b6c3e…`；vbmeta 65536 `5f28dc5a…` | dtbo 23347019 `8b4abbb3…`→`8579e948…`；vendor_boot 15155200 同 salt→`1ea46ed1…` | boot/recovery = `7728e30f…`（TEST）；vbmeta_system = `22de3994…` |
| `official_1.5.10.063` | boot 100663296 `29587643…`；init_boot 8388608 `9b677f4a…`；vbmeta 65536 `dc44c3bb…` | dtbo 23346967 `e1465bf1…`→`eba8e275…`；vendor_boot 15155200 同 salt→`3469e58d…` | boot/recovery = `7728e30f…`（TEST）；vbmeta_system = `22de3994…` |
| `official_1.5.10.358` | 无 `inputs`（`requires_complete_firmware=false`） | 无 | 无（改用 `root_system358.json` 的整分区白名单） |

> 这张表是 legacy 分水岭的直接证据：`.117/.063` 的原厂 boot/recovery 就是 AOSP 测试密钥链，
> `.229` 起改成 OEM 密钥链（`7b34b551…`）。

### 5.4 设备现有启动链“字节白名单”与槽位选择（预生成 profile 路线）

`root_system358.json` / `root_system259.json` / `root_hyperos4.json` 的 `compatible` 给出
每个启动分区（`_a`）的 `allowed[] = {name（候选文件）, length, sha256}`。`aX` 的判定：

1. 读设备当前槽位的启动分区 → 对每个分区要求“文件长度 == `allowed.length`（或分区整长）且
   SHA256 命中某一条 allowed”；命中即视为“现有启动链匹配”。
2. `.358` 特殊：先校验 A 槽 8 个分区（boot/init_boot/vbmeta/abl/vbmeta_system/recovery/dtbo/
   vendor_boot）；A 不匹配则读 B 槽 8 个分区再校验；两者都不匹配 → 
   `.358 B 槽定义不完整，未写入。` / `现有启动链不属于 ZUXOS 1.5.10.358 基准或内置候选组合：<分区>，已停止写入。`
   通过后：A 匹配选 A，否则切 B（`A 槽不是 .358；B 槽八个启动分区均已核验，选择 B 槽。`）。
3. OS4 移植包（`root_hyperos4.json`，9 个分区含 pvmfw）必须命中对应白名单，且 ABL 不匹配时
   `HyperOS4 v1 必须保留该移植包的配套 ABL；现有 ABL 不匹配，已停止写入。`
4. 这套检查**不解析 AVB 结构**（纯字节 SHA256 白名单），与动态路线的 AVB 结构校验互补。

### 5.5 生成后 / 写入后的统一检查

| 阶段 | 检查 | 失败文案 |
|---|---|---|
| 生成 | 每个产物 `len == 分区 Count*4096` 且 sha256 == build 记录 | `生成镜像长度或 SHA256 不符：<分区>` |
| 写前 | build 记录里的文件 SHA256 复算一致 | `生成镜像在核验后发生变化：<分区>` |
| 写入 | EDL `--sendxml=<program>.xml` 返回成功 | （EDL 层文案，见 SPEC-FLOWS） |
| 回读 | 完整回读 `len == Count*4096` 且 sha256 == 生成值 | `现场 Root 完整回读不符，停止后续写入和启动：<分区>` |
| 槽位 | GPT 布局/槽位与 ADB 槽位一致；A/B 底层 vbmeta_system 相同 | `Android 槽位与实际 GPT 路由不一致，停止提取后的修补` / `A/B 底层系统不同，所选槽位不属于当前系统；未写入 Root。` |

### 5.6 验证/重签阶段错误文案总表（C++ 逐条复刻文案）

| 模块 | 文案 |
|---|---|
| `Bg.a` 切分 | `缺少 AVB 头`、`AVB 区域无效`、`AVB 字段越界`、`AVB 数据越界` |
| 描述符遍历 | `AVB 描述符越界`、`AVB 描述符无效`、`AVB 描述符长度无效` |
| 重签 | `不支持的 AVB 哈希算法`、`AVB 链公钥长度不同`、`AVB 缺少待更新的分区描述符`、`动态签名不支持此算法`、`公开 AOSP 测试密钥不匹配`、`无签名 AVB 头包含认证数据` |
| 校验（hash 描述符） | `启动链哈希缺少输入分区：<名>`、`不支持的启动链哈希描述符`、`启动镜像过短：<名>`、`整包 AVB 哈希与基准不一致：<名>` |
| 校验（chain） | `启动链缺少输入分区：<名>`、`启动链公钥不匹配` |
| `Bo.A` 结构 | `AVB 镜像过短`、`缺少 AVB footer`、`AVB footer 范围错误`、`AVB 头无效`、`AVB 格式不支持`、`AVB RSA 公钥格式错误`、`AVB 摘要不一致`、`AVB RSA 签名无效`、`AVB 十六进制字段无效` |
| `BH` 镜像 | `启动镜像缺少 AVB footer`、`暂不支持此 boot 格式`、`暂不支持此 init_boot 格式`、`修补后镜像超过实际分区容量` |
| 计划/身份 | `现有 AVB 公钥不属于已核验的底层，停止修补`、`OS4 ABL 与现有 AVB 公钥不匹配，停止修补。`、`原系统识别与 OS4 启动链冲突，停止自动签名。`、`当前 ABL 的签名/回滚兼容性未验证，不能自动套用免解 BL 路线。` |
| OS4 | `OS4 底层核验缺少分区：<名>`、`OS4 配套 vbmeta 的完整启动链描述符不匹配。`、`OS4 配套 vbmeta 与实际 vendor_boot 描述符不一致。`、`OS4 实际启动链不匹配：<名>，未授权刷写。`、`HyperOS4 v1 启动链元数据不完整。` |
---

## 6. 依赖 .NET 特有 API 的地方 与 C++ 迁移建议

### 6.1 AVB/ABL 路径实际用到的 .NET API 清单

| # | API | 位置 | 用途 | 备注 |
|---|---|---|---|---|
| 1 | `new RSACryptoServiceProvider(4096)` + `.FromXmlString(File.ReadAllText(...))`，`PersistKeyInCsp=false` | `BG.cs:356-358` | 载入 AOSP 测试私钥 | .NET Framework CAPI CSP 的 `<RSAKeyValue>` XML 格式；`PersistKeyInCsp=false` 避免写密钥容器 |
| 2 | `.ExportParameters(false).Modulus` | `BG.cs:256` | 取模数构造 AVB 公钥 blob | 只有 `Modulus` 被用；指数隐含 65537 |
| 3 | `BigInteger.ModPow(BigInteger(2), 8192, n)`（`System.Numerics`） | `BG.cs:274` | 计算 `rr = 2^8192 mod n` | 结果用 `ToByteArray()`（小端、可能多 1 个 0 字节）倒序写入 |
| 4 | `RSACryptoServiceProvider.SignHash(hash32, CryptoConfig.MapNameToOID("SHA256"))` | `BG.cs:373` | 生成 512 B RSA 签名 | = PKCS#1 v1.5 + SHA-256 DigestInfo；**输入是 32 B digest，不是原文** |
| 5 | `RSACryptoServiceProvider.VerifyHash(hash32, OID, sig)` | `BO.cs:220` | 验签 | 同上 |
| 6 | `ImportParameters(new RSAParameters{ Modulus=pub[8..8+512], Exponent={1,0,1} })` | `BO.cs:215-219` | 从 AVB 公钥 blob 还原 RSA 公钥 | 指数硬编码 `01 00 01` |
| 7 | `SHA256.Create()` + `TransformBlock/TransformFinalBlock/ComputeHash` | `BG.cs/BO.cs/BH.cs` | salt‖内容、Header‖Aux 等流式哈希 | C++ 用现有 `kc::security::Sha256`（CNG）即可 |
| 8 | `CngKey.Import(..., CngKeyBlobFormat.EccPublicBlob)` + `ECDsaCng.VerifyData` | `BC.cs:229/265-275` | ABL 证书链 ECDSA 验签 | 已是 Windows CNG API，C++ 直接对等用 `BCrypt*` |
| 9 | `BigInteger.ToByteArray()` 长度语义 | `BG.cs:274-278` | 大端定长编码 | 注意：`ToByteArray()` 是二进制补码小端；正数最高位为 1 时会多一个 `0x00` 字节，代码用 `Math.Min(modulus.Length, array2.Length)` + 倒序写来规避 |
| 10 | `RSACryptoServiceProvider.SignData/VerifyData` | `BR.cs:184/220`、`A\L.cs:104/120` | **非 AVB**：公告/授权响应签名 | 不要误移植进 AVB 模块 |

### 6.2 C++ 侧实现建议（结合当前工程）

当前 C++ 工程用 Windows CNG（`crypt32 bcrypt …`，见 `src/cpp/CMakeLists.txt`）做 SHA-256/HMAC，
静态构建可丢 OpenSSL。AVB 重签需要“RSA-4096 私钥 PKCS#1 v1.5 签名 + 公钥验签”，有两条路：

**路线 A（推荐）：CNG 导入私钥 + BCryptSignHash**

1. 构建期把 `aosp-test-avb.xml` 转成 `BCRYPT_RSAFULLPRIVATE_BLOB`（或运行期解析 XML，
   但 XML 已是随包资源，运行期解析也完全可接受）。
2. CNG 私钥 blob 布局（**所有整数是大端**，长度必须精确等于 `cb*`）：
   > ⚠️ 实测坑（2026-10-31，g++/MinGW + Windows CNG）：CNG 的 `BCRYPT_*_BLOB` 整数是
   > **大端**（与 `BCryptExportKey` 导出一致），不是老 CryptoAPI `PRIVATEKEYBLOB` 的小端；
   > 按小端构造会稳定得到 `STATUS_INVALID_PARAMETER (0xC000000D)`。已用真实
   > `aosp-test-avb.xml` 与 Windows 自己导出的 2048/4096 私钥 blob 双向验证。

```c
// BCRYPT_RSAKEY_BLOB 头（6 个 ULONG = 24 字节，之后跟数据）
typedef struct {
    ULONG Magic;        // BCRYPT_RSAFULLPRIVATE_MAGIC = 0x33415352 ('RSA3')
    ULONG BitLength;    // 4096
    ULONG cbPublicExp;  // 3
    ULONG cbModulus;    // 512
    ULONG cbPrime1;     // 256
    ULONG cbPrime2;     // 256
} BCRYPT_RSAKEY_BLOB;
// 紧随其后：e(3) ‖ n(512) ‖ p(256) ‖ q(256) ‖ dp(256) ‖ dq(256) ‖ qi(256) ‖ d(512)，全部大端
```

  XML 字段是 base64 大端无符号整数 → 解码后**直接按原字节序**拼入即可（不要反转）。
  `dp/dq/qi` 就是 XML 的 `DP/DQ/InverseQ`。
  `BCryptImportKeyPair(alg, NULL, BCRYPT_RSAFULLPRIVATE_BLOB, &hKey, blob, len, 0)` 导入后：
  `BCryptSignHash(hKey, &{BCRYPT_PKCS1_PADDING_INFO, L"SHA256"}, digest, 32, sig, 512, &written, BCRYPT_PAD_PKCS1)`
  —— 注意 `pbInput` 是 **32 字节 digest 本身**（不是哈希对象句柄），CNG 会自己补 DigestInfo。
  验签用 `BCryptVerifySignature(hPubKey, &{BCRYPT_PKCS1_PADDING_INFO, L"SHA256"}, digest, 32, sig, 512, BCRYPT_PAD_PKCS1)`，
  公钥 blob 用 `BCRYPT_RSAPUBLIC_BLOB`（Magic=`BCRYPT_RSAPUBLIC_MAGIC`=`0x31415352`，后跟 e/n，同样大端）。
3. 这条路零新增依赖；CNG 的 PKCS#1 v1.5 行为与 .NET `SignHash` 等价（同一个 DigestInfo）。

**路线 B（可作 CI 交叉校验 / 兜底）：纯大整数模幂**

从 XML 取 `n`、`d`、`e`（Boost.Multiprecision `cpp_int`）：

```
digest = SHA256(header‖aux)
EM     = 00 01 FF*458 00 ‖ DigestInfo_SHA256 ‖ digest          // 512 B
sig    = EM^d mod n                                             // 512 B 大端
verify: sig^e mod n == EM（再从 digest 位置取 32 B 比较）
```

4096 位模幂在 PC 上是毫秒级，一次 Root 只做 1–2 次，完全够。优点：不依赖 CSP/CNG 导入细节，
跨平台、可做单元测试；缺点是需自己写大整数（Boost 已够）。**建议 A/B 都实现并用同一组
自测向量互相验证**（A 的产物必须能被 B 验签，反之亦然）。

**绝不能只依赖“签名能生成”而跳过验签自测**：bootloader 不接受时设备无法启动，代价是砖。

### 6.3 其它 .NET 特有之处（边界说明）

| .NET 特性 | 是否在 AVB 路径 | C++ 对应 |
|---|---|---|
| `JavaScriptSerializer` 解析内嵌 JSON | 资源侧（`root_profiles.json` 等），非 AVB | Qt `QJsonDocument` |
| `GZipStream` / 自写 LZ4 帧 | init_boot ramdisk 重压（非 AVB 本体，但决定 init_boot 内容） | zlib + 自写 LZ4 帧（可参考 `BH.b/c`） |
| `Version.TryParse` 4 段比较 | `Bb.Legacy` 阈值 | 自写 `QVersionNumber` 或拆分比较 |
| `Regex` ZUXOS 版本提取 | `Bb.A` | `QRegularExpression` |
| `RSACryptoServiceProvider.FromXmlString` | AVB 私钥 | 见 §6.2 |
| `ECDsaCng/CngKey` | ABL 平台证明 | `BCryptVerifySignature`（P-256/P-384） |
| `BitConverter.ToString(hash).Replace("-","").ToLowerInvariant()` | 所有 SHA256 输出 | `QByteArray::toHex()`（小写） |

### 6.4 与现有 C++ 代码的落点建议

工程里已有 `src/cpp/kc/root/img/BootImage.h`（AVB footer 读写）与空的 `src/cpp/kc/root/avb/` 目录，
建议：

| 模块 | 职责 | 复用 |
|---|---|---|
| `kc/root/avb/AvbTypes.h` | 常量（§0.3）、大端读写内联、`VbmetaParts` | — |
| `kc/root/avb/AvbVbmeta.{h,cpp}` | `splitVbmeta/buildVbmeta/遍历描述符/updateAndSign`（§1、§2） | `kc::security::Sha256` |
| `kc/root/avb/AvbKey.{h,cpp}` | XML→CNG blob / 公钥 blob 编码 / PKCS#1 v1.5 sign+verify（§1.4、§6.2） | CNG `bcrypt` |
| `kc/root/avb/AbImage.{h,cpp}` | boot/init_boot v4 头解析、kernel/ramdisk 提取、`rebuildBootImage`（§2.6、§3.4） | 扩展 `BootImage.h` |
| `kc/root/avb/AblImage.{h,cpp}` | ABL 容器解析 + 平台证明（§4.4、§4.5） | CNG SHA-384/ECDSA |
| `kc/root/avb/AbvVerify.{h,cpp}` | 描述符校验/验签（§5.1 表 4–6） | `AvbVbmeta` |

---

## 7. 与 SPEC-FLOWS / SPEC-SUPPORT 的勘误（合并文档时请以本文为准）

| # | 文档与位置 | 现表述 | 正确表述 |
|---|---|---|---|
| 1 | SPEC-FLOWS §5.3.3 | 描述符通用头「tag u64 LE + num_bytes_following u64 LE」 | **AVB 全部多字节字段是大端**；`BG.cs` 逐字节 `num=(num<<8)|b` 拼大端；avbtool 用 `'!QQ'`（`!`=network order） |
| 2 | SPEC-FLOWS §5.5.5 步 2 | `ph0: p_filesz=148、p_memsz=117440512`；`ph2: p_filesz=33554432` | 按**原始 8 个 u32 字**比较：ph0 `w4=148, w6=0x07000000`、`w5(p_memsz)=0`；ph2 `w4=w5=3896, w6=0x02000000`。C++ 按字比较，不按 ELF 字段名拆（该 ELF 带有 Qualcomm 私有语义） |
| 3 | SPEC-FLOWS §5.5.5 步 5 | cert0 对「`data[a2..num3)`（metadata 头 + 签名区前半）」验签 | 签名区间 = **平台元数据 288 B + 哈希表 144 B = 432 B**，即 `[a2, num3)`；签名区在 `[num3, num4)`，不在签名范围里 |
| 4 | SPEC-SUPPORT.md §ABL 信任判定第 1/2/3 条 | 「ABL 命中 dynamic_trust / BK / Bk → **保留**」 | 命中白名单只表示**跳过 BC.A 平台证明**；非 legacy、非 OS4 时仍然写 `test-abl.bin`。只有 legacy（<1.5.10.183）**不写 abl**、OS4 分支**回写原 ABL**。见 §4.3 决策表 |
| 5 | （补充说明）`root_layout.bin` | 线索称“疑为布局锚点/哈希” | 它是 **LUN0 的 GPT 前 6 个扇区**（4096 MBR + 4096 GPT 头 + 4×4096 分区项 = 24576 B，sha256 `e0465c7ae5c14cbb7cbdbff23085e4d53a59372ea3c36153b32ab457a768c558`），由 `A.b.a(bytes,0)` 解析成 112 分区布局锚点；**与 AVB 无关** |

---

## 8. 风险点与实施建议（交付给 Lead 的浓缩版）

1. **无实机镜像样本**：工作区只有 `aosp-test-avb.xml`、`test-abl.bin`、各 JSON 资源，没有
   `boot/init_boot/vbmeta/vbmeta_system/原厂 abl` 镜像。本文所有二进制结论都来自
   反编译代码 + 资源元数据 + libavb/avbtool 权威定义。上线写路径前，先做“只读解析/校验”
   并用一台真机 dump 一次启动链做对照（fixture 不要提交进 git，或按现有许可要求存放）。
2. **footer 布局与 avbtool 不同**（§2.7）：内容后直接接 vbmeta、不补 4096 块、footer 在分区最后
   64 B。C++ 若改成 avbtool 风格，`original_image_size/vbmeta_offset/vbmeta_size` 语义要同步调整，
   且必须真机验证 boot（chain 分区）能被接受。
3. **容量规则**：`内容(4096 对齐) + vbmeta ≤ 分区字节数 − 4096`，分区字节数必须取 GPT 的
   `Count*4096`，不能用镜像文件长度；否则会写出超界/覆盖 footer。
4. **算法硬失败**：只支持 hash 描述符 `sha256 + digest_len=32`、`alg=2 + hash_size=32 +
   signature_size=512 + public_key_size=1032`。遇到其它（sha512、RSA2048、persistent digest、
   public key metadata 非空）必须像原程序一样**明确拒绝**，不要“兼容处理”。
5. **ABL 平台证明的覆盖面未知**：`BC.A` 的期望常量取自 `test-abl.bin`；对 .229/.117/.063 等
   其它原厂 ABL 是否逐字节匹配，没有样本可验证（.259/.358 原厂 ABL 靠 `dynamic_trust` 跳过）。
   实现时要保证“解析失败/不匹配 = 停止”，不能静默降级为“直接换 ABL”。
6. **安全边界**：AOSP 测试私钥是公开的，任何人都能签 test-key vbmeta；因此
   `BG.A()` 对 13 个工具（含私钥 XML、test-abl.bin、kptools、ko）的 length+sha256 校验、
   以及 `rom_manifest.json` 校验，是防止“资源被替换后仍被信任”的关键，必须一起移植。
7. **OS4 分支假设**：要求现存 vbmeta 已是测试密钥签名、ABL=`64fbd81f…`、vendor_boot 精确命中
   OwnerVendorHash、`vendor_boot` 描述符与 vendor_boot 内嵌完全一致。任一项变化就 fail-closed
   （报 `OS4 ABL 与现有 AVB 公钥不匹配` 等），不要放宽。
8. **legacy 分支的 ABL 不变**意味着它依赖原厂 ABL 自身信任 AOSP 测试链（由
   `root_stock_systems.json` 的 chain_checks 佐证）；若遇到“固件版本 <1.5.10.183 但 ABL 是 OEM
   密钥链”的混合体，代码路径不会做 ABL 替换 → 可能写完 root 后无法启动。C++ 移植建议加一条
   **只读**告警（不改原行为）：legacy 且 `Bo.A(abl 对应链)` 探测不到测试密钥时提示风险。
9. **salt/随机性**：重签全程不用随机数，salt 沿用原描述符 → 可做逐字节回归测试；这也意味着
   同一原厂镜像每次生成的产物完全相同（可缓存/可复现）。
10. **数字镜像长度**：`vbmeta` 生成物长度原样保留（65536/12288/8896/6912 等，取决于原文件），
    写盘时若小于分区尺寸需要零填充到分区尺寸（预生成路线 `Array.Resize(65536)` 的做法），
    动态路线因为输入就是整分区，天然等长。

---

## 附录 A：源码索引（行号来自 `tmp\y700-decomp-clean`）

| 内容 | 位置 |
|---|---|
| AVB 常量（Test/OEM/StockKernel hash） | `B\BG.cs:20-25` |
| vbmeta 切分 `Bg.a(byte[])` | `B\BG.cs:185-208` |
| 描述符遍历 `Bg.A()` | `B\BG.cs:210-242` |
| 取公钥 blob / 公钥 SHA256 (`a()`/`B()`) | `B\BG.cs:244-252` |
| AVB 公钥 blob 编码（n0inv/rr） | `B\BG.cs:254-280` |
| **重签入口** `Bg.A(dict,dict)` | `B\BG.cs:282-383` |
| 描述符校验（hash / chain） | `B\BG.cs:385-445` |
| AVB 验签 `Bo.A(file,keyHash)` | `B\BO.cs:121-224` |
| hash 描述符校验 `Bo.A(file,Bn)` | `B\BO.cs:88-119` |
| footer 读取/镜像重组 | `B\BH.cs:93-130` |
| boot v4 kernel 提取 / init_boot ramdisk 提取 | `B\BH.cs:132-139` / `:359-366` |
| init_boot 补丁 + 重签（四代调用两参重载） | `B\BH.cs:442-557` |
| ABL 容器解析 | `B\BC.cs:304-376` |
| ABL 平台证明 | `B\BC.cs:378-386` |
| ABL 证书/DER/ECC 校验 | `B\BC.cs:91-302` |
| ABL+vbmeta_system 成对白名单 | `B\BK.cs:15-52` |
| OS4 判定 / 全链 / 白名单 | `B\BN.cs:54-184` |
| 四代动态构建 `BJ.A` | `B\BJ.cs:43-210` |
| 四代执行器（KB/A） | `B\BJ.cs:825-1022` |
| 原系统签名上下文 `Bb` | `B\BB.cs:27-268` |
| 整包启动链校验 `aZ.A`/`az` | `A\aZ.cs:17-444` |
| 预生成 profile 刷写 `aX` | `A\aX.cs:390-522`（.259 固定路径）/ `:621-879`（通用路径） |

## 附录 B：C++ 落地检查清单

- [ ] 大端读写工具（u16/u32/u64 BE 的 get/put + 越界抛错），错误文案对齐 §5.6。
- [ ] `splitVbmeta`：magic/长度/区域校验（§1.1）。
- [ ] 描述符遍历：tag/nbf/8 对齐/边界/结束位置（§1.3.1）。
- [ ] tag=2/tag=4 解析与写回（§2.3）；`nbf` 不变式。
- [ ] AVB 公钥 blob 编码：1032 B / SHA256 == `7728e30f…`（单测 §1.4）。
- [ ] 重签：`SHA256(Header‖Aux)` + PKCS#1v1.5 SHA-256（§2.4），与 .NET 行为对齐（自测：用公钥验签）。
- [ ] 启动镜像重组：4096 对齐 + vbmeta + footer 更新 + 容量 `-4096`（§2.6）。
- [ ] 描述符校验：hash（salt‖前 image_size 字节）/ chain（内嵌 vbmeta 公钥 SHA256）（§5.1）。
- [ ] 验签：footer/裸 vbmeta 双入口，公钥 blob 位数/长度、摘要、RSA（§5.1）。
- [ ] ABL：容器结构解析 + 证书链 ECDSA 验签 + 四段比较（§4.4/§4.5），test-abl 锚点单测。
- [ ] 决策表：OS4 / legacy / dynamic_trust / BK / Bk / 平台证明（§4.2/§4.3）。
- [ ] 错误文案逐条一致（§5.6、§4.6），便于日志排障。
- [ ] 资源完整性：13 个 dynamic-root 工具 + `rom_manifest.json` 的 length+SHA256（§8-6）。
- [ ] 回归：`test-abl.bin` 自比对通过；`BC.A(test-abl,test-abl)` 通过；公钥 blob 哈希等于 TestKeyHash。
