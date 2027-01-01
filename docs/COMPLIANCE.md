# 合规说明（Compliance Notes）

> 本文件记录 KunClient 在**开源许可**、**分发义务**、**功能红线**三方面的
> 实际处理方式与判断依据。改动相关代码前请先读这里。
>
> 最后更新：2026-12-05

---

## 一、开源许可

### 1.1 本项目

| 项目 | 内容 |
|---|---|
| 许可证 | **GPL-3.0-only**（SPDX 标识） |
| 许可证全文 | 仓库根 `LICENSE`，全文另见 `LICENSE-GPL-3.0.txt` |
| 源码地址 | `https://github.com/Xiaokunovo/KunClient`（或实际仓库地址，发布时替换） |

GPLv3 允许商业分发与收费，但**必须**满足：

- 源码可得（本仓库公开）；
- 不得对用户行使 GPL 权利附加额外限制；
- 分发二进制时提供源码获取方式（见 §2.2）。

### 1.2 第三方依赖

| 类别 | 清单文件 | 覆盖范围 |
|---|---|---|
| Rust crate | `src/rust2/THIRD_PARTY-NOTICES-RUST.md` | **643 个**外部 crate，逐条列版本 + 许可证 |
| 复制进源码的第三方数据/代码 | `src/rust2/THIRD_PARTY-NOTICES-COPIED-CODE.md` | 小米 `<sig>` 内置签名（来自 AGPL-3.0 的 GeekFlashCore）、penumbra 的 MTK 模块参考说明 |
| C++ / Qt 栈 | `THIRD_PARTY-NOTICES.txt` | Qt6(LGPL-3.0)、OpenSSL(Apache-2.0)、FFmpeg(LGPL-2.1+) 等 |
| 完整许可证原文 | `THIRD_PARTY-NOTICES-{GPL-3.0,LGPL-2.1,LGPL-3.0}.txt` | 各许可证全文 |

**已核查**：扫描 `Cargo.lock` 652 个依赖，**无 GPL / AGPL 系 crate**，
不存在传染性许可证冲突。

### 1.3 随包分发的第三方二进制

| 组件 | 许可证 | 版权方 | 来源 |
|---|---|---|---|
| `adb.exe` / `fastboot.exe` / `AdbWinApi.dll` / `AdbWinUsbApi.dll` | Apache-2.0 | Google Inc. | developer.android.com/tools/releases/platform-tools |
| `scrcpy` + `scrcpy-server` | Apache-2.0 | Genymobile | github.com/Genymobile/scrcpy |

三者均**以未修改形式**随包分发，符合各自许可证要求。
声明见 `THIRD_PARTY-NOTICES.txt` 第 5、6 节。

### 1.4 商业组件

`tools/vmp/` 下仅有辅助脚本（`protect-vmp.sh` / `enable-vmp.bat` / `README.md`），
**不含 `VMProtect_Con.exe` 与工程文件**，构建脚本会检测三者是否齐备，
缺失时自动跳过 VMProtect 分支。

> ⚠️ 若将来引入 VMProtect，需持有其商业授权，并在
> `THIRD_PARTY-NOTICES.txt` 中补充说明。

---

## 二、分发义务

### 2.1 包内必须包含的文件

`build-release.sh` 已自动拷入：

```
LICENSE                               ← GPLv3 声明
DISCLAIMER.md                         ← 免责声明（用户解压即见）
THIRD_PARTY-NOTICES.txt               ← 第三方组件声明
THIRD_PARTY-NOTICES-RUST.md           ← Rust crate 清单
THIRD_PARTY-NOTICES-{GPL,LGPL}*.txt   ← 许可证原文
版本说明.txt                           ← 构建信息 + 校验值 + 源码地址
```

任一缺失，脚本会 `fail` 中止（见脚本第 2 步）。

### 2.2 GPLv3 §6：源码提供方式

分发二进制时，必须让接收方知道如何取得源码。目前做法：

- `版本说明.txt` 中写明仓库地址；
- `LICENSE` 中指向源码位置。

> 若将来采用「书面承诺提供源码」方式（GPLv3 §6(b)），需在包内附上
> 有效期不少于三年的书面承诺，且承诺方须为实际分发者。

---

## 三、功能红线

### 3.1 已移除：FRP 清除

**状态：已移除（2026-12-05）**

官网免责声明「二、设备归属与合法授权」明确承诺：

> 本工具不提供清除 FRP、解锁账号锁或绕过激活验证的功能，
> 也不提供任何针对上述防盗机制的专项操作、额度或代操作服务。

而旧代码存在 `m:remove-frp` 分支，实际下发：

```
fastboot erase frp
fastboot erase config
fastboot erase persist
```

**这是清除 FRP 的操作，与上述承诺直接冲突。**

处理方式：

| 位置 | 处理 |
|---|---|
| `Workbench.slint` 菜单项「MI 移除 FRP」 | 删除 |
| `Workbench.slint` 的 `menu-command` 映射 | 删除 |
| `Workbench.slint` 的 `is-dangerous` 判定 | 删除该项 |
| `Workbench.slint` FBD 模式「擦除Frp」勾选框 | 删除（该属性从未被 Rust 读取，属悬空） |
| `Workbench.slint` 的 `erase-frp` 属性 | 删除 |
| `main.rs` 的 `remove-frp` 分支 | **保留但改为拒绝** |

**为什么保留匹配分支而不是彻底删除**：老版本的快捷指令、外部脚本可能仍在
调用 `m:remove-frp`。彻底删除会让它落到 `未知动作`，用户会以为是程序坏了；
保留一个明确的拒绝分支，能告诉用户「这是合规移除，不是故障」。

### 3.2 保留：OEM 解锁（`oem-unlock`）

**判断：保留。**

该功能改写 `devinfo` 分区中的 OEM 解锁标志字节，等价于
`fastboot flashing unlock` 所依赖的同一机制，属于**用户自有设备的
Bootloader 解锁**，是 Android 官方支持的能力。

与 FRP 清除的区别：

| | FRP 清除 | OEM 解锁 |
|---|---|---|
| 目的 | 绕过厂商防盗/账号锁 | 允许刷写自定义系统 |
| 前提 | 无需设备所有者授权 | 通常需先在系统设置中开启「OEM 解锁」 |
| 性质 | 规避他人对设备的控制 | 设备所有者行使处置权 |
| 行业惯例 | 多数正规工具不提供 | 通用能力 |

### 3.4 新增：MTK exploit 框架（仅占位，2026-12-12）

**状态：已实现框架，不含任何利用逻辑。**

为支持「宿主显式注入策略」的需求，`kun-mtk/src/exploit.rs` 提供了策略契约与执行框架：

| 位置 | 内容 |
|---|---|
| `Strategy` trait | 策略契约：名称、适用阶段、执行接口 |
| `StrategyChain` | 有界（上限 16）、有序（按注入顺序）、可取消的执行链 |
| `Kamakiri` / `Carbonara` / `HeapBait` | **占位实现**：只声明元数据，`execute` 恒返回 `NotApplicable` |

**明确不做的事**（与 §3.1 一致）：

- 不内置任何漏洞利用算法（堆喷射参数、指令补丁、地址表）；
- 不内置任何设备侧载荷（shellcode、patcher 二进制）；
- 不提供「默认已注册」的策略集 —— 新建的链**为空**；
- 不做 FRP / 账号锁绕过。

**为什么占位实现也要存在**：CLI 的策略链是「逐个尝试直到命中」。
没有占位实现时，宿主未注入策略会走到 panic 或魔法值分支。
占位让「未配置策略」成为一个**显式的、可日志化的结果**。

**测试保证**：`exploit::tests::all_placeholder_chain_reports_no_completion`
证明占位链跑完恒为「不适用」，绝不报告完成。

> ⚠ 若将来要实现真正的策略，需先在本文件补充授权与边界说明，
> 并同步更新官网免责声明 —— 见 §六 的「免责声明漂移」待办。

### 3.5 新增：MTK seccfg 保留式修改（2026-12-12）

**状态：已实现。**

`kun-mtk/src/boot_control.rs` 的 `SecCfg::unlocked_variant()` 只修改**锁状态字段**，
**原样保留 `enc_hash`**（密钥哈希）。

**理由**：改哈希会让设备认为签名不匹配而卡在开机画面 —— 那是**变砖**，
比不解锁更糟。保留式修改是唯一安全的做法。

这与 §3.2 保留 `oem-unlock` 同性质：写的是设备自己已有的状态，
不是绕过校验。要解锁 bootloader 走 `devinfo` 的 OEM 解锁标志（官方机制），
本模块不碰。

### 3.6 其它敏感功能

以下功能保留，但都有明确的二次确认与风险提示：

| 功能 | 风险 | 现有保护 |
|---|---|---|
| `factory-reset` / `mi-factory-reset` | 清空用户数据 | 菜单内联二次确认 + `--yes` 闸门 |
| `erase-lun` / `format-disk` | 整盘/分区表丢失 | 二次确认 + 危险项标记 |
| `write-gpt` | 分区表写坏变砖 | 二次确认 + 危险项标记 |
| `sens-write` | 改写 persist/modem 等敏感分区 | 强制备份 + 回读校验 |
| `wo` / `e`（物理偏移写/擦） | GPT 丢失时的救砖路径，误用即变砖 | `--yes` + 偏移范围校验 |

---

## 四、数据与隐私（PIPL 口径）

| 项目 | 实际行为 |
|---|---|
| 环境上报 | **默认关闭**。只认精确值 `KUN_ENV_REPORT=1` |
| 上报内容 | 仅 OS / 架构 / 版本号三类非敏感字段 |
| 设备信息 | 不上传。设备读数仅本地显示 |
| 日志上传 | 需用户主动点击，且上传前可见内容 |
| 隐私政策 | `/legal/privacy`，随包 `bin/website/` 内含副本 |

代码位置：`kun-app/src/env_report.rs`（模块头注释记录了 PIPL 判断依据）。

---

## 五、检查清单（发版前逐项确认）

- [ ] `LICENSE` 在包根目录
- [ ] `DISCLAIMER.md` 在包根目录
- [ ] `THIRD_PARTY-NOTICES*.txt` 齐全
- [ ] `THIRD_PARTY-NOTICES-COPIED-CODE.md` 齐全（复制进源码的第三方数据）
- [ ] `版本说明.txt` 含源码地址
- [ ] 新增依赖后重新生成 `THIRD_PARTY-NOTICES-RUST.md`
- [ ] 新增依赖后扫描是否引入 GPL/AGPL crate
- [ ] 新增功能后复核是否触碰 §3.1 的 FRP 红线
- [ ] 官网免责声明与实际功能一致（**这是最容易漂移的一项**）
- [ ] 隐私政策与实际采集行为一致

---

## 六、已知待办

1. **免责声明与功能的一致性靠人工维护**，容易漂移。
   建议后续加一个构建期检查：扫描代码里是否存在 `frp` 相关 fastboot 命令，
   若存在而 `DISCLAIMER.md` 声明不提供，则构建失败。
2. 官网 `/legal/*` 页面与包内 `DISCLAIMER.md` 目前是两份独立文本，
   存在不同步风险。建议改为单一来源生成。
