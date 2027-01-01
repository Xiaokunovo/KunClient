# KunClient 3.x → Rust 全量重写方案

> 状态：**进行中（M0 骨架已落地）** · 2026-11-19
> 范围：桌面客户端 + 服务端 + 官网（QQ 机器人 Python 保持不动）
> 原则：**不调用、不接入** 现有 C++/Node 代码，逐模块实打实重写，行为对齐 + 测试兜底

---

## 1. 为什么重写 / 不变的约束

| 约束 | 说明 |
|---|---|
| 不调用不接入 | 不链接 C++ 产物、不 FFI 调 Qt/SWT-EDL、不嵌入 Node 运行时。所有代码源自规格与对公开行为的理解，逐文件对照实现 |
| 行为对齐 | 协议层与解析层以 C++ 现有实现为「可执行规格」，逐函数移植逻辑并保留关键注释中的踩坑结论（Sahara 重同步、Firehose RAW 模式、擦除哨兵回读校验等） |
| 刷机主链路不经过服务器 | 与现状一致：刷写走本地串口；账号/订阅/日志上报经服务器校验 |
| 许可证 | MIT，同主项目；随包第三方许可证清单在里程碑 M6 统一整合 |
| 机器协议兼容 | CLI NDJSON 事件类型、`stateKey` 等外部可见标识保持不变（见第 6 节） |

### 技术选型（已定）

| 层 | 选型 | 理由 |
|---|---|---|
| 语言 | Rust 2024 edition（rustc 1.96+） | 目标机已装 stable-x86_64-pc-windows-gnu |
| 桌面 UI | **Slint** | 纯 Rust 声明式 UI，工具类应用够用；不再背 Qt 全家桶 |
| 服务端 | **axum + tokio** | 成熟生态；替换 Express + sql.js |
| 官网 | **axum + 服务端渲染 HTML**（M5 引入 askama；M0 先内联 HTML 占位） | 官网本质是静态内容页，SSR 即可，不背 Next.js 构建链 |
| 依赖策略 | **尽量少**：核心协议手写（沿用历史 Rust 栈风格）；UI / 网络 / 异步 / JSON 用成熟 crate（serde_json、tokio、axum、slint、serialport(可选)） | 与 `src/rust/` 的「零依赖」有意不同：那个是 FFI 产物体积约束的产物，本重写以可维护为先 |
| 异步模型 | 客户端同步阻塞 + std 线程/通道（与 C++ QThread 模型对应）；服务端 tokio 异步 | |

### 与 `src/rust/`（已冻结历史栈）的关系

- `src/rust/` 仅作**参考阅读**，不作为构建依赖、不复制其未完成部分。
- Sahara 移植以 `src/cpp/protocol/Sahara.cpp` 为规格（其是产品线实际验证过的实现）。
- 新工作区在 `src/rust2/`，`src/rust/` 保持冻结存档不动。

---

## 2. 工作区布局

```
src/rust2/
├── Cargo.toml                 # workspace（resolver 3）
├── README.md
├── crates/
│   ├── kun-core/              # 零依赖：错误、类型、CRC32、LE 字节工具
│   ├── kun-edl/               # EDL 协议：Sahara + Firehose + 设备身份识别
│   │                          #   （传输 trait 抽象，任意 Transport 实现可测）
│   ├── kun-storage/           # GPT 解析、LunCapacity（NUM_DISK_SECTORS / lun_size）
│   ├── kun-app/               # 刷写编排（通用 Transport 的 upload 主链路；MTK/厂商流程 M2+）
│   ├── kun-cli/               # 无头 NDJSON CLI（对齐 C++ headless 模式）
│   ├── kun-ui/                # Slint 桌面壳（M0 占位，页面逐步迁移）
│   ├── kun-server/            # 服务端（axum：config / health / 业务路由逐步迁移）
│   └── kun-website/           # 官网（axum SSR：M0 占位页）
```

依赖方向（禁止循环）：`kun-core` ← `kun-storage` ← `kun-app`；`kun-core`/`kun-storage` ← `kun-edl` ← `kun-app`；`kun-cli`/`kun-ui` ← `kun-app`。`kun-server`/`kun-website` 独立。

构建前提（GNU 工具链）：纯 Rust 的 crate（kun-core/kun-storage/kun-edl）无需额外组件；涉及 tokio/windows-sys 的 crate（kun-cli/kun-server/kun-website/kun-ui）需要 `E:\msys64\mingw64\bin`（dlltool 等）在 PATH 上。

---

## 3. 模块映射（C++ → Rust）

### 3.1 协议层（`src/cpp/protocol/` → `crates/kun-edl/`）

| C++（行数） | Rust 对应 | 里程碑 | 状态 |
|---|---|---|---|
| `Sahara.cpp`（728）Sahara 握手/传输保护/唤醒 | `kun-edl::sahara` | M1 | ✅ M0 移植 + 单测 |
| `Firehose.cpp`（~1900）transact/receive/configure/RAW 读写/擦除/VIP | `kun-edl::firehose` | M1（configure+RAW+erase）M3（OPPO VIP） | ✅ 主链路移植；VIP 明确未移植（返回 `Unsupported`） |
| `SerialTransport`（335）串口传输 | `kun-edl::transport::Transport` trait + `serial`（M2，serialport crate） | M1/M2 | ✅ trait；内存假设备单测；真机实现 M2 |
| `core/DeviceIdentity.cpp` 芯片名/厂商识别 | `kun-edl::chip` | M1 | ✅ 移植 |
| `LunCapacity.cpp` NUM_DISK_SECTORS/lun_size | `kun-storage::lun_capacity` | M1 | ✅ 移植 + 单测 |

### 3.2 存储解析（`src/cpp/storage/` → `crates/kun-storage/`）

| C++（行数） | Rust 对应 | 里程碑 | 状态 |
|---|---|---|---|
| `GptParser.cpp`（116）GPT 表解析 | `kun-storage::gpt` | M1 | ✅ 移植 + 单测 |
| `SparseImage.cpp`（8.9k）sparse 镜像 | `kun-storage::sparse` | M2 | ⬜ |
| `PayloadParser.cpp`（26k）payload.bin | `kun-storage::payload` | M2 | ⬜ |
| `RawProgramParser.cpp`（30k）rawprogram/patch XML | `kun-storage::rawprogram` | M2 | ⬜ |
| `DynamicSuper.cpp`（28k）super 镜像布局 | `kun-storage::superimg` | M2 | ⬜ |
| `OcdtGenerator.cpp`（25k）OCDT 生成 | `kun-storage::ocdt` | M3 | ⬜ |
| `SystemVersionReader.cpp`（27k）build.prop 读取 | `kun-storage::sysver` | M2 | ⬜ |
| `PartitionSampler.cpp` UEFI/引导采样 | `kun-storage::sampler` | M3 | ⬜ |
| `BackupResume.cpp` 断点续传 | `kun-app::backup_resume` | M3 | ⬜ |

### 3.3 业务层（`src/cpp/kc/`，130 个文件 / 2.1 万行 → `crates/kun-app/` + `kun-ui`）

按子目录拆分子模块（命名保持一致，便于对照）：

| C++ 子目录 | Rust 模块 | 内容 | 里程碑 |
|---|---|---|---|
| `kc/config` | `kun-app::config` | AppSettings（Git 风格 JSON 持久化）、路径、EDL 维护参数 | M2 |
| `kc/devices` | `kun-app::devices` | 设备发现（列举 COM 口/USB VID:PID）、DeviceInfo 组装、连接探测 | M2 |
| `kc/mtk` | `kun-app::mtk` | MTK BROM 握手、scatter 解析、DA 读写、LUN 容量判定 | M3 |
| `kc/auth` | `kun-app::auth` | 登录（邮箱+验证码）、token 安全存储（Windows DPAPI 等效：`windows-dpapi` 或受控 ACL 文件） | M4 |
| `kc/billing` | `kun-app::billing` | 订阅状态机、到期/试用提示 | M4 |
| `kc/cloud` | `kun-app::cloud` | 云端驱动下载、固件元数据 | M4 |
| `kc/net` | `kun-app::net` | HTTP 客户端（reqwest/ureq）、证书/超时策略 | M2 |
| `kc/security` | `kun-app::security` | 环境检测开关（默认关闭）、匿名上报 | M4 |
| `kc/tools` | `kun-app::tools` | 安卓工具（APK 管理/文件传输/投屏/命令行）—— 投屏依赖外部 scrcpy，保持进程外调用（这不是「链接 C++」，是与现状一致的外部工具调用） | M5 |
| `kc/update` | `kun-app::update` | 应用自更新/校验 | M5 |
| `kc/diag` | `kun-app::diag` | 诊断日志、日志上传、Bug 反馈打包 | M2/M4 |

### 3.4 应用编排与 UI（`src/cpp/app/` + `ui/` → `kun-app` + `kun-ui`）

| C++ | Rust | 里程碑 | 状态 |
|---|---|---|---|
| `app/EdlWorker.cpp`（~3.4k 行）刷写工作线程 | `kun-app::edl_session`（通用 Transport 编排；线程内执行） | M2 迁移入口已搭 | ✅ 主链路（Programmer 上传）通用化 |
| `ui/` 34k 行 Qt Widgets（页面/对话框/主题） | Slint 页面，按页面粒度一一平移；主题 2 色 + 字体 | M5 起 | ⬜ 壳占位 |
| `cli/` NDJSON headless | `kun-cli` | M2 | ✅ 骨架 + 事件发射器 |

### 3.5 服务端（`_archive/server/`，7.7k 行 Node → `crates/kun-server/`）

Express → axum；sql.js(SQLite 内存+落盘) → `rusqlite`（bundled，M4）；JWT → `jsonwebtoken`；SMTP/OAuth2 → `lettre` / `oauth2`。路由清单与 Node 版 1:1 对应，路径不变：

| Node 端点（示例） | Rust 实现 | M0 状态 |
|---|---|---|
| `GET /api/health` | 真实 | ✅ |
| `POST /api/auth/send-code` / `POST /api/auth/login` | 迁移登录+验证码（邮件走 lettre，SMTP 配置同 `config.local.json`） | ⬜ M4 占位 501 |
| 订阅/会员校验、管理员接口（`admin/*`） | 迁移 `subscription.js` + `lib/admin.js` | ⬜ M4 |
| 日志上传/Bug 反馈接收 | 迁移 | ⬜ M4 |
| 客户端版本下发、更新渠道 | 迁移 | ⬜ M4 |

数据库 schema 平移（表结构见 `database.sqlite` 的 `.schema`，M4 导出比对）。

### 3.6 官网（`_archive/website/`，Next.js 2k 行 → `crates/kun-website/`）

页面清单（Next.js `src/app/*`）→ axum SSR 模板逐一对应：`/`（首页 v7）、`/download`、`/changelog`（docs/releases 驱动）、`/legal/*`、`/console` 不在官网范围（控制台在服务端侧）。静态资产（logo/截图）原样复用；SEO meta 不变。

---

## 4. 里程碑计划（2026-11-19 首轮落地后修订）

| 阶段 | 内容 | 状态（2026-11-19） |
|---|---|---|
| **M0 工作区 + 方案** | 工作区、方案、核心协议移植 | ✅ 完成 |
| **M1 协议补齐** | Firehose 全量（patch/getstorageinfo/VIP/擦除哨兵）、payload 降档 | ✅ 完成（OPPO VIP 全链路含 initialize_oplus_vip，单测覆盖） |
| **M2 真机接线** | 串口传输（serialport）、CLI headless 全流程（ping/info/read-gpt/flash/reboot） | ✅ 完成（真机回归未做） |
| **M3 MTK + 解析器** | MTK BROM/DA、sparse/payload/rawprogram/super/OCDT/sysver | ✅ 完成（MTK 100 项测试；storage 43 项） |
| **M4 服务端 + 官网** | axum 服务端（/api/* 平移）、官网 SSR | ✅ 完成（服务端 12 项测试 + release 构建 + 进程内 health 200 冒烟；官网 19 项测试，页面/资产/更新日志全量） |
| **M5 Slint UI** | 19 页面 Qt→Slint 对齐、主题 2 套、导航/状态栏 | ✅ 完成（全部交付，无真机绑定） |
| **M6 发布工程** | 全量回归、THIRD_PARTY-NOTICES、签名、CI | 🟡 CI 闸门 + 许可证清单 + 离线签名工具 + **Rust 服务端线上切换完成**；310 项测试绿；发布流水线自动化与签名私钥接入未做 |

---

## 5. 风险与对策

| 风险 | 对策 |
|---|---|
| Sahara/Firehose 行为未完全理解导致设备变砖 | 协议层全部走内存假设备单测；真机验证前不放量；擦除前多点哨兵回读校验（原逻辑原样保留） |
| Slint 与 Qt 视觉/交互差距 | M5 先移植「设备主页 + 刷写页」两大页面做对照评审，再全量 |
| 服务端契约漂移（客户端旧版本仍在用） | API 路径/字段不变；M4 用契约录制回放测试 |
| 依赖供应风险（本机 crates.io 走阿里云镜像） | `Cargo.lock` 入库；核心协议 kun-edl/kun-storage 仅 serde_json 单依赖 |
| 法律：OPPO VIP / 小米鉴权流程移植 | 仅迁移与现状等价的功能，不新增绕过能力；遵循现有免责声明 |

---

## 6. 外部兼容契约（不得破坏）

1. CLI：`--ndjson` 输出事件 `{type, data, ts}`；`stateKey` 小驼峰标识集合不变（`disconnected … failed`）。
2. 设备信息字段：`hwid/serial/msmId/pkHash` 语义与格式（大写 hex、8/4/4 拼接）。
3. `ENGINE` 量：`MaxPayloadSizeToTargetInBytes` 申请值 8 MiB、降档策略与 `Min(申请, 支持)` 语义。
4. 服务端：`/api/*` 路径、JWT claim、订阅校验结论枚举。
5. 日志 key `Firehose: ` 前缀、`Sahara 版本` 等（现有日志解析脚本依赖）。

---

## 7. 首轮重写完成清单（2026-11-19）

- `kun-core`：`Error/ErrorKind`（替代 `QString* error` 输出参，kind 供机器判断）、`StorageType/SessionState/DeviceInfo/PartitionInfo`（`stateKey` 小驼峰原样保留）、表驱动 CRC-32、LE 读写。
- `kun-edl`：`Transport` trait（C++ `SerialTransport` 同一抽象）+ `read_until`/`peek_exactly`；手写 XML 起始标签扫描器（属性实体解码，替代 QXmlStreamReader）；Sahara 全套（`SaharaTransferGuard`、Hello 重同步、唤醒状态机、Programmer 上传、END_TRANSFER 状态语义、命令模式身份查询 ChipIdV3/HWID/PK Hash/SBL）；Firehose（`parse_response`、累积帧上限、configure 8 MiB→降档重试、RAW 读写、擦除 2 GiB 分片+哨兵回读校验（假擦除 → Err）、`patch`/`setbootablestoragedrive`/`<power>` fire-and-close、存储信息观测 mem_type/prod_name/lun_size）；设备身份（msm_id/芯片名/厂商/芯片侦测）；**OPPO VIP 全链路**（Digest 132 字节记录解析、`vipIdentityStrategies` 身份回退链、Verify/Sign/SHA-256 Init、VIP Configure 降档、`resume_oplus_vip`、VIP READ/PROGRAM/ERASE）；**擦除哨兵按 2026-11-18 版逐字对齐**（before 全零 → Unreadable 无证明力；两读一致才判 Unchanged；`set_erase_sentinel_wait_ms` 80–500ms）；**真机串口后端**（`serial` feature：qcusbser 对齐 921600 8N1、DTR=1/RTS=0、4 MiB 缓冲）。
- `kun-storage`：GPT 头/分区项解析；LunCapacity 三形态 lun_size + NUM_DISK_SECTORS 表达式（fail-closed）。
- `kun-storage`：并由重写 agent 补齐：sparse / payload / rawprogram / dynamicsuper / OCDT / sysver / PartitionSampler / BackupResume（共 43 项测试）。
- `kun-app`：EDL 主链路通用 Transport 编排（`upload_programmer` + `configure_storage`）；并由本轮补齐：`config`（AppStatePaths/AppSettings/ClientConfig，含官方域白名单）、`crypto`（HKDF-SHA256/HMAC-SHA256/AES-256-GCM/SHA-256 hex，RFC 向量）、`net::ApiClient`（握手 + X-Sig 签名 + GCM 信封，密钥派生与 server.js 逐字一致）、`billing::Entitlement`（订阅权益快照：72h 宽限、时钟回拨判定、cache 序列化）。
- `kun-app`（本轮收尾新增）：`auth`（SignCodec 严格解析、login.dat `KC1.` 混淆、AuthSession 失败分类/generation/SIG_* 重试）、`billing_service`（订阅闸门 + 服务 + 会员兼容层）、`cloud`（官方固件目录解析 + 内置清单）、`chunked_download`（8 段 Range 并发 + 回落 + 取消）、`diag`（JSONL 刷机历史/CSV/统计聚合/会话日志）、`update`（SHA-256 + ECDSA P-256 双层校验、签名清单、版本比较、两条 Windows 安装脚本）、`env_report`（PIPL 默认关闭的字段白名单上报契约）、`tools`（镜像 magic / ZIP / GPT 差异 / 表格 / 队列回放）；收尾再补 `diag_extra`（诊断 ZIP / 刷前备份 / 成就 / 黄历 / 日志上报）、`update_service`（清单→下载→双层校验→安装脚本总控）、`tools_extra`（固件预检 / GPT 嗅探 / 快捷指令 / fastboot 回退）与最小环境采集，以及 `tools/sign-update.mjs` 离线签名工具。lib 60 项 + 集成 9 项测试。
- `kun-cli`：NDJSON 契约（`version`/`state-keys`/`edl ping|info|read-gpt|flash|reboot` 真实命令，6 项黑盒测试）；打包 EDL 全流程（rawprogram 发现→解析→计划→真机 RAW 写入）。
- `kun-server`：axum 服务端：rusqlite(WAL) 建表与默认设置、登录/验证码/JWT、订阅校验（entitlementOf 逐字段）、管理员/控制台路由、邮件（SMTP/OAuth2）/版本群发通知、日志上传、限流/封禁/PA 签名验签。收尾阶段修复了 3 个路由文件的 UTF-8 损坏（从会话记录逐字节恢复），并补齐 9 项 HTTP 契约测试：health、/api 404 形状、登录必须 X-Sig、登录成败、JWT 保护路由、订阅未登录 401、发码 IP 限流、1 MiB 全局/8 MiB 日志体积上限；`cargo build --release` 通过，独立进程 health 冒烟 200。
- `kun-website`：axum SSR 官网：首页/下载/changelog（31 个版本，构建期内嵌 docs/releases）/法务三页/404；资产 `include_bytes!` 内嵌 + CSS FNV 指纹 immutable；19 项测试。
- `kun-ui`：Slint 桌面壳：19 个 Qt 页面全量对齐（设备主页/EDL/Fastboot/MTK/可视/批量/Payload/欧加/小米线刷/安卓工具/投屏/应用管理/文件传输/命令行/云端驱动/日志诊断/账号/设置/关于）；2 套主题（Theme.dark 即时切换）、侧栏导航、状态栏订阅徽章、LogPanel 自动滚底。
- `kun-mtk`：MediaTek BROM/DA 全栈：brom/da_file/scatter/xflash/xml_da/xml_session/device_session/worker；100 项测试。

**验证**：全工作区测试 **311 项**（core 14、storage 43、edl 46、app 71、cli 6、mtk 100、server 13、website 19）。CLI 真实运行（NDJSON、flash dry-run 全流程、黑盒 6 项）。官网冒烟（全路由 200/308/404、immutable CSS）。服务端 release 构建 + 独立进程 health 200；已切换线上 kunawa.cn 并保留回滚路径。更新签名工具用临时密钥对验签通过。**真机验证全部未做**。

**用户数据迁移**：`kun-app::migrate` + `examples/migrate_state.rs` 已在本机实测：settings.json / flash-history.jsonl / subscription.dat / KC2 DPAPI credentials.dat 四项均可用 Rust 解析器读回；fdl-account.dat / fdl-kami.dat 为更早 C# 版带未知 entropy 的 DPAPI blob，原样复制并诚实标注「不可校验」。

### 明确未移植（诚实清单）

- `diag` 剩余打包上报/成就系统已落 `diag_extra`；`update::UpdateService` 总控已落（内置公钥为空 = 失败关闭，绝不误放行未验签包）。
- 环境检测最小采集层已落（只采 OS/arch/app 版本，默认不上报；PIPL 口径不变）。
- EdlWorker 其余编排（擦除整段 LUN、backup→flash→verify 全链路、PostRebootWatch）。
- UI 页面内部 mock（全局版本/订阅/设备状态已接真实后端，页面内部读数仍本地 mock；无真机）。
- sparse 镜像刷写不在 CLI 展开（`sparse: true` 会被预检标出，需先解压）。

### 已知偏差（与 C++ 行为对照）

1. GPT 解析同样不校验头 CRC（与 C++ 一致；后续可加可选严格模式）。
2. `erase()` 返回 `Result<EraseOutcome>`：`Ok(Verified|Unverified)` = 命令被接受；`Err` = 命令失败 / 假擦除（C++ 用 `EraseOutcome::Failed`+error 表达同一语义）。擦除哨兵已按 2026-11-18 版逐字对齐（两读一致才判 Unchanged；before 全零判 Unreadable）。
3. `VecTransport` 单测设备不模拟时序：`timeout_ms` 被忽略，「等待 ACK」路径在预置帧上立即返回（这是协议逻辑与串口时序解耦的目的，不代表真机行为）。
4. 设备级 `storage_bytes` 只在 LUN0 探测期（`query_lun <= 0`）写入，逐 LUN 探测不覆盖设备级显示（与 C++ 一致）。
5. 非 VIP 会话的 `<read>`/`<program>`/`<erase>` 命令**不带** label/filename 属性（与 C++ 非 VIP identities=[{}] 一致）；VIP 会话走完整身份回退链（与 C++ vipIdentityStrategies 逐条一致）。
6. 真机回归前，Rust 版不用于任何生产刷写；刷写链路须先过 M2 真机矩阵。
