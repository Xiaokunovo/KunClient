# KunClient 项目合法性审查报告

- 审查日期：2027-01-01
- 审查对象：`E:\flashtool`（C++ 4.x 客户端 `src/cpp`、Rust 1.0.18 客户端 `src/beta-1.0` / `src/rust2`、服务端 `kun-server`、官网 `kun-website`、QQ 机器人 `qqbot-dafeiyu`、`rootkit/` 随包工具、发布物 `deliverables\1.0.18`）
- 审查方式：读代码、读法务/许可文档、核对 git 状态与公开仓库状态、检查发行包内容
- 声明：本报告是基于代码与公开信息的合规审查意见，**不构成执业律师出具的法律意见书**；涉及刑事风险、商业化发行前，请让执业律师复核（重点：§三.1 小米签名、§三.2 MtkDaPatch）。

---

## 一、总体结论

**结论：项目本身是一个「中性技术工具」项目，不等于违法项目；但以当前状态对外发布并不完全合规。**

| 维度 | 判定 | 说明 |
|---|---|---|
| 工具用途本身 | ✅ 基本合法 | 本地刷机 / 分区读写 / 固件解析，限「本人合法所有或已获授权的设备」；免责声明、用户协议、隐私政策较完整；FRP 清除已实际移除并有自动测试兜底 |
| 开源许可履约 | 🔴 **不合规（发布阻塞）** | 当前对外分发的 1.0.18 版本对应源码**没有入库也没有公开**；README / 第三方声明还写着 MIT；随包缺 GPL 许可文本 |
| 特殊功能（绕过认证类） | 🟠 灰色 / 中风险 | 小米 EDL 免授权签名（无来源许可）；C++ 版 `MtkDaPatch` 含真实 DA 补丁（短路 SLA/sgpt 校验） |
| 个人信息保护 | 🟠 需修正 | 隐私政策、bcrypt、跨境单独同意都做了；但「本地功能可离线使用」与「登录必填」自相矛盾；两版环境检测口径不一致 |
| 运营合规 | 🟡 / 🟠 | 用户协议与 GPLv3 冲突；QQ 机器人用 NapCat 非官方协议端；官网无 ICP 备案号（境外服务器可免，但需确认） |

> 一句话：**「能不能用」层面风险可控（已做免责/红线切割）；「能不能这样发」层面有硬伤——GPLv3 那几个问题不修，等于在违约分发。**

---

## 二、P0 —— 发布阻塞项（必须先修）

### P0-1 GPLv3 的「对应源码」实际没有公开（🔴 高）

现象与证据：

- 官网下载页、`home.html`、应用设置页、`src/beta-1.0/Cargo.toml`、根 `LICENSE` 均声明 **GPL-3.0**。
- 发布脚本 `src/beta-1.0/build-single-beta.ps1` 明确用 `src/beta-1.0` 构建 1.0.x 单文件 exe（1.0.18 即来自此）。
- 但 `git ls-files src/beta-1.0` = **0 个文件**，`git status` 显示 `?? src/beta-1.0/`（整目录未跟踪）；本地最后一次提交是 2026-12-13，工作区还有 **595 项修改 / 244 个未跟踪条目**。
- 公开仓库现状：GitHub `Xiaokunovo/KunClient` 最后 push 为 2026-10-31、许可证元数据仍显示 MIT；Gitee `Xiaokunovoawa/kun-client` 的 main/master 与最新 tag（v3.1.7）也停留在旧的 C++ 版本，**没有 1.0.x Rust 版的源码**。

为什么不合规：GPLv3 §6 规定，以目标码（exe）形式分发时，必须通过同一渠道提供**对应版本的完整源码**或有效的书面承诺。现在的 1.0.18 二进制，外界拿不到对应源码，也未附书面承诺。

修复：

1. 把 `src/beta-1.0/`（含 `Cargo.lock`、`THIRD_PARTY-NOTICES-RUST.md`、`THIRD_PARTY-NOTICES-COPIED-CODE.md`）提交并推送到 GitHub / Gitee，打上 `v1.0.18` 之类的版本 tag；
2. 下载页同一位置给出「对应源码」链接；已发出去的 1.0.x 历史版本也要能对应到源码；
3. 以后每次发版：先推源码 tag，再放二进制。

### P0-2 同一仓库存在三套互相打架的许可证声明（🔴 高）

| 位置 | 现在写的是 |
|---|---|
| 根 `LICENSE` | **GPL-3.0-only**（并说明因移植 GPLv3 的 MTK9400-Pro 而整体转 GPLv3） |
| `src/beta-1.0/Cargo.toml`、官网、`SettingsDialog.slint` | GPL-3.0 |
| 根 `README.md`「开源协议」 | **MIT License**（还链到了 `LICENSE`） |
| 根 `THIRD_PARTY-NOTICES.txt` 第 1 条 | **「KunClient 自身代码以 MIT 许可证发布」** |
| `third_party/swt-edl/README.md` | **MIT License（同 KunClient 主项目）** |
| `LICENSE` 正文 | 写「全文见 `LICENSE-GPL-3.0.txt`」——**该文件不存在**（GPL 全文实际在 `THIRD_PARTY-NOTICES-GPL-3.0.txt`） |

后果：GPLv3 要求向接收者提供许可证副本，且不得对 GPL 授予的权利附加限制（§4、§10）；「MIT」表述会误导下游/二次开发者，也可能被认定为对许可状态的虚假陈述。

修复：统一为 `GPL-3.0-only`；把 GPL 全文复制/改名为 `LICENSE-GPL-3.0.txt`；同步改 `README.md`、`THIRD_PARTY-NOTICES.txt`、`swt-edl/README.md`；`LICENSE-MIT-backup.txt` 要注明「仅对历史版本有效」。

### P0-3 发行包（单文件 exe）没有随包附 GPL / 第三方许可文本（🔴 高）

- `src/beta-1.0/pack-single.py` 打进 exe 的资源包只有 `platform-tools`、`scrcpy`、`rootkit` 三块，**不含 `LICENSE`、GPL 全文、`THIRD_PARTY-NOTICES*`、`DISCLAIMER.md`**；应用内只有设置页一行「GPL-3.0」文字和官网链接。
- `tools.zip` 被重新打包成只有 4 个 exe/dll（adb、fastboot、两个 AdbWin dll），**Google platform-tools 的原 `NOTICE.txt` 被丢掉了**（Apache-2.0 §4(d) 要求保留 NOTICE）。`scrcpy.zip` 保留了 `LICENSE.txt`（✓）。
- `rootkit/NOTICE.md` 会被打进资源包（✓），列了 Magisk / KernelSU / KernelSU-Next / SukiSU / KernelPatch / APatch 的来源、版本、许可——这是好做法，但还不够：这些是 **GPL-2.0 / GPL-3.0 的真实二进制**，随包分发需要「许可证文本 + 源码获取途径（或书面承诺）」。

修复：

1. 把 `LICENSE`、`LICENSE-GPL-3.0.txt`、`THIRD_PARTY-NOTICES*.txt`、`THIRD_PARTY-NOTICES-RUST.md`、`DISCLAIMER.md` 打进资源包（或在「关于」/设置页可完整查看），并在「关于」页写明「源码地址 + 对应版本 tag」；
2. 恢复 platform-tools 的 `NOTICE.txt`，并附 Apache-2.0 全文；
3. rootkit 目录补各工具的 LICENSE 全文，并附一份对 Magisk 等 GPL 二进制的**书面源码提供承诺**（或固定版本源码归档）。

### P0-4 用户协议条款与 GPLv3 冲突（🟠→高）

`kun-website/src/templates/legal_terms.html` 第四条、第六条：

- 「严禁对本工具进行**反向工程、破解、二次打包、去授权**、注入恶意代码或**用于搭建同类商业服务**」；
- 「我们授予您一项个人的、非独占的、**不可转让的、可撤销的**使用许可」。

而 GPLv3 授予的权利是**不可撤销**的，且明确允许修改、再分发（含商业分发）；许可方不得对行使 GPL 权利附加额外限制（§8、§10）。这两句与 GPLv3 直接冲突，对 GPL 代码无效，还有被认定为「附加限制」→ 反而构成自己违约的风险。

修复：改为只禁止 GPL 不反对的行为——去掉版权声明、冒充官方/商标滥用、攻击服务器、传播恶意代码等；删掉「禁止二次打包」「可撤销」「不可转让」这类措辞。

### P0-5 「本地功能可离线使用」的文案与实际强制登录冲突（🟠 个人信息 / 消费者权益）

- 隐私政策第五条写：「客户端的**本地刷机、分区读写等功能不依赖账号，可离线使用**」；
- 实际：根 `README.md` 写「**账号登录仍然必填**（邮箱验证码 / 密码 / 密钥），登录后全部功能开放」；首次启动还有 `LegalDialog` 强制勾选同意三份文件才能继续。

风险：《个人信息保护法》第 16 条——不得以个人不同意处理其个人信息为由拒绝提供产品或服务（处理属于提供必要功能的除外）。如果本地刷机并不需要账号，却把登录/同意作为使用本地功能的前提，属于典型的「捆绑同意 / 强制同意」风险；同时文案不一致也可能被认定虚假宣传。

修复：二选一——(a) 本地核心功能放行、免登录可用（与隐私政策一致）；(b) 若坚持登录，改掉隐私政策与协议的表述并说明必要性，同时把「使用本地功能」与「同意隐私处理」解耦。

---

## 三、P1 —— 功能层面的法律风险（需法务确认或调整）

### 1. 小米 EDL「免授权签名」内置（🟠 中风险，需法务确认）

- 位置：`src/beta-1.0/crates/kun-edl/src/xiaomi_sig.rs` 的 `BUILTIN_SIGNATURES`（5 条十六进制 `sig1..sig5`）；`THIRD_PARTY-NOTICES-COPIED-CODE.md` §1 已注明来源 `edl9008` / `Shawu Tool` 的 `MiAuth.cs`。
- 性质：绕过小米/红米 888 及更早机型 Firehose 阶段的 `<sig>` 认证，否则无法读写。属于**设备侧访问控制**，不是版权保护措施。
- 风险点：
  - 来源的两份参考源码目录**都没有 LICENSE**，原始出处只写「公開流傳的免授权签名（QCEDLSENDFH-MI_NOAUTH）」，**权利链不明**；
  - 厂商（小米）可能主张这是规避其安全机制，存在民事/不正当竞争争议空间；
  - 文档自己标注了「⚠ 发布前建议请法务确认」——这个标注应当被真正落实，而不是仅留文字。
- 建议：保留免责声明与「仅限本人设备」；商业化/大范围分发前请律师过目；更稳妥的做法是提供「用户自备签名」的入口，默认不内置；至少不要把「免授权」当卖点宣传。

### 2. C++ 版 `MtkDaPatch` 是真实的 exploit 级代码（🟠→🔴，最高优先处理）

- 位置：`src/cpp/kc/mtk/MtkDaPatch.cpp` / `.h`。`patchDa2()` 会：
  - `CMD:SET-HOST-INFO` → `CMD:CUSTOM`
  - 短路 DA2 的 sgpt 校验（ARM32 shellcode）
  - 短路通用 SLA 签名校验 / Infinix、Oppo、Vivo、AArch64 的 Remote SLA
  - 改写 Oppo 允许标志
  - `DA.SLA ENABLED` → `DA.SLA DISABLE`
  - `patchAndFixHash()` 重算 DA2 hash 写回 DA1；`isCarbonaraPatched()` 对应「Carbonara」补丁
- 头注释自述移植自「MultiFlash-Tool / SakuraEDL 初始提交的 mtkclient C# 栈」（**未在 THIRD_PARTY-NOTICES 里声明来源与许可**，需核实 mtkclient 的许可证并补声明）。
- 接入情况：`src/cpp/CMakeLists.txt` 把它列进构建（进 C++ 版二进制），但全仓搜索显示**只有单元测试调用它**，未接 UI 主流程。作为对比，Rust 版 `kun-mtk/src/exploit.rs` 只是占位（执行恒返回 `NotApplicable`，有测试证明），处理得更高明。
- 风险：绕过芯片厂商安全认证（SLA/sgpt）的代码属于高敏感「规避技术措施/可能作为侵入工具」代码；若被用于非授权设备，存在触及《刑法》第 285 条第 3 款（提供侵入、非法控制计算机信息系统程序工具）、第 286 条的风险；即便只用自己设备，也可能违反厂商 EULA。
- 建议：**不编入发行二进制**（从 CMake 移除，或改占位实现，只保留文档说明）；如保留，则补齐来源许可声明、并让律师确认。

### 3. 强开 OEM 解锁 / seccfg 解锁 / 一键 ROOT（🟡 一般可接受，注意措辞）

- `oem-unlock` 写 devinfo 的解锁标志；`SecCfg::unlocked_variant` 只改锁状态、保留 `enc_hash`；「一键 ROOT」调用 Magisk / KernelSU / SukiSU / APatch 官方工具修补 boot。
- 这些本质上都是 Android 社区通用能力，对本人设备属于正当处置；但对「强开」的表述要注意：绕过了系统设置里的 OEM 解锁开关，可能违反厂商条款/影响保修。继续保留二次确认与风险提示即可。

### 4. C++ 版「环境检测」的隐私合规（🟠 个人信息）

- `src/cpp/kc/security/EnvReportService.cpp` 会枚举本机**进程名**（抓包/逆向工具名单）、系统根证书 Subject/Issuer、系统代理注册表，默认关闭、用户显式开启后才在下次启动运行，隐私政策第七节有披露——方向正确。
- 需注意：
  - 进程列表、证书属于「可反映个人活动的信息」，要确保「匿名」是真的匿名（不关联账号/IP/设备指纹）；
  - 误判封号要有申诉通道（现有 `AppealDialog` ✓）；
  - **两版口径不一致**：Rust 1.0.x 的 `env_report.rs` 只上报 OS / 架构 / 版本号，而隐私政策第七节描述的是 C++ 版（进程 / CA / 代理）→ 统一或按版本分别说明；
  - README 里「开启后才做逆向 / 抓包工具的匿名探测上报」容易被读成默认开启，建议措辞改成「默认关闭，开启后才……」。

### 5. 已核实「红线」是干净的（✓）

- **FRP 清除已移除**：`Workbench.slint` 菜单与属性已删，`main.rs` 的 `remove-frp` 只返回拒绝；`kun-ui/tests/compliance.rs`、`kun-mtk/tests/compliance_contract.rs` 有自动测试防止回归。
- **无 IMEI / MEID 改写**（仅 ROM 工具里的一句「不含 IMEI 改写」文案）。
- **vivo LBL/LK 解锁修补未实现**（`docs/release-1.0.11.md` 有记录）。
- **Rust 版 exploit 框架只占位**，无算法无载荷。
- **无关闭杀毒 / Windows Defender** 等代码。

---

## 四、P2 —— 其他问题与建议（不阻塞发布，但建议修）

| # | 事项 | 说明与建议 |
|---|---|---|
| 1 | rootkit 捆绑 GPL 二进制的源码义务 | Magisk v31.1（GPL-3.0）、Magisk Alpha、KernelSU v3.3.2（GPL-2.0）、KernelSU-Next v3.4.2、SukiSU Nova v3.0.1、KernelPatch 0.14.0 / APatch kpimg（GPL-2.0）。`rootkit/NOTICE.md` 写了来源+版本+许可（✓），还应附**各许可全文**与**书面源码提供承诺**（或固定版本的源码归档） |
| 2 | C++ 静态 Qt 与声明不符 | `ucrt64-static-release` 预设 + `KC_FORCE_STATIC_DEPS=ON` 是**静态链接 Qt**，但 `THIRD_PARTY-NOTICES.txt` 写「动态链接」。因项目整体是 GPL-3.0，静态链 Qt（LGPLv3）在 GPL 兼容下没问题（LGPLv3 §4(b)），但文档要改；若以后想闭源，需重新评估 |
| 3 | platform-tools NOTICE 丢失 | 见 P0-3，`tools.zip` 重打时把 Google 的 `NOTICE.txt` 丢了；需恢复并附 Apache-2.0 全文 |
| 4 | `third_party/swt-edl` 来源不明 | README 自称 MIT，且说「最初作为第三方组件引入」，但没有上游来源/许可证明。建议补出处或确认自研 |
| 5 | `opensource/GeekFlashCore` 未加忽略 | 这是 AGPL-3.0 的参考仓库（带独立 `.git`），主仓库既未跟踪也未 `.gitignore`，`git add -A` 会把它带进去 → 建议加进 `.gitignore` |
| 6 | 仓库状态长期滞后 | 595 项未提交 / 244 个未跟踪条目；GitHub 最后 push 2026-10-31。除了 GPL 风险，也建议发版前跑一遍 `gitleaks` 之类的凭据扫描（`.keys/update-private.pem`、`.runtime/` 已在 `.gitignore` 里 ✓） |
| 7 | QQ 机器人（`qqbot-dafeiyu`） | 用普通 QQ 号 + NapCat 协议端模拟客户端，可能违反腾讯服务协议、有封号风险；群消息会送 DeepSeek 第三方处理（需告知群成员/取得同意）；自动踢人/禁言易发纠纷。建议只当内部工具，不进对外发布包 |
| 8 | 官网没有 ICP 备案号 | 隐私政策说服务器在中国香港；境外托管通常无需大陆 ICP 备案，但 `.cn` 域名需实名、网站需符合《互联网信息服务管理办法》等。若以后迁回境内服务器，必须备案。另外运营主体为个人，纠纷/品牌阶段可考虑软著登记 |
| 9 | 代码签名 / UPX | 单文件 exe 用 UPX 压缩，容易被杀软误报（属体验问题，不违法）。有条件建议做代码签名 |

---

## 五、整改清单（按优先级）

**P0（发新版前必须完成）**

- [ ] 把 `src/beta-1.0/` 提交并推送到 GitHub / Gitee，打 `v1.0.18` tag；下载页给出对应源码链接
- [ ] 统一许可证为 GPL-3.0-only：改 `README.md`、`THIRD_PARTY-NOTICES.txt`、`third_party/swt-edl/README.md`；补 `LICENSE-GPL-3.0.txt`
- [ ] 发行包（资源 ZIP / 关于页）随附 `LICENSE` + 全部 `THIRD_PARTY-NOTICES*` + `DISCLAIMER.md`；恢复 platform-tools `NOTICE.txt`
- [ ] 修改 `legal_terms.html` 与 GPLv3 冲突的两处措辞
- [ ] 解决「本地功能可离线使用」与「登录必填」的矛盾

**P1**

- [ ] 法务确认小米 EDL 签名；考虑改为用户自备签名
- [ ] 把 C++ 的 `MtkDaPatch` 移出发行构建（或改占位）；补来源/许可声明
- [ ] 统一两版「环境检测」口径与隐私政策第七节
- [ ] rootkit 各 GPL 工具补许可全文 + 源码提供承诺

**P2**

- [ ] 修正 Qt 静态链接表述；`opensource/GeekFlashCore` 加入 `.gitignore`；补 `swt-edl` 来源
- [ ] QQ 机器人仅内部使用；官网确认 ICP/域名实名情况
- [ ] 发版前凭据扫描；条件允许时做代码签名

---

## 六、主要依据

- 《GNU 通用公共许可证 v3.0》§4（许可证副本）、§5（修改作品）、§6（目标码分发与对应源码）、§8、§10（不得附加额外限制）
- 《GNU 宽通用公共许可证 v3.0》§4（静态链接与重新链接——本项目整体 GPLv3 时兼容）
- Apache License 2.0 §4(d)（保留 NOTICE）
- 《中华人民共和国个人信息保护法》第 6、13、16、38、39 条；《网络安全法》第 21、24、27 条；《数据安全法》
- 《中华人民共和国刑法》第 285 条（非法获取计算机信息系统数据、非法控制计算机信息系统；提供侵入、非法控制程序工具）、第 286 条（破坏计算机信息系统）、第 287 条之二（帮助信息网络犯罪活动）
- 《中华人民共和国著作权法》关于技术措施的规定；《计算机软件保护条例》
- 项目自身：`docs/COMPLIANCE.md`、`DISCLAIMER.md`、`THIRD_PARTY-NOTICES*.txt`、`src/beta-1.0/THIRD_PARTY-NOTICES-COPIED-CODE.md`
- 公开仓库状态：GitHub `Xiaokunovo/KunClient`（API：2026-10-31 最后 push、license=MIT）、Gitee `Xiaokunovoawa/kun-client`
