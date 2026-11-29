# kun-app 移植对照（PORTING）

> 更新：2026-11-28（云端功能全链路接通；下方 11-23 记录为历史快照）

## 2026-11-28：云端功能从「库级完成」推进到「端到端可用」

| 能力 | 之前 | 现在 |
|---|---|---|
| 云端自更新 | 库 + 单测（公钥空、无网络实现、UI 不接） | 全链路：服务端清单接口 + `HttpUpdateSource` + 8 段 Range + 双层验签 + UI 一键更新；配置见 `CLOUD-SETUP.md` |
| 更新签名互操作 | 仅 FakeVerifier | `P256Verifier` 实测通过 P-256 DER 签名（与 `sign-update.mjs` 同口径） |
| 固件目录 | 仅解析/内置清单 | `api firmware` + 云端驱动页按钮，服务端清单优先、失败回落内置 |
| 分块下载 | 有真实 fetcher，无调用方 | 由 `HttpUpdateSource` 调用，支持自定义头（票据/鉴权） |
| 日志上传 | 仅 LogUploadService + FakeUploader | `ApiClientLogUploader` + `upload_log_files`，设置页「上传日志」 |
| 环境上报 | 契约与服务端不一致（直接 POST 字段） | nonce 挑战 + puzzle answer + HMAC 签名；默认关闭、最小采集 |

端到端测试：`crates/kun-app/tests/update_http_e2e.rs`（本地 HTTP 服务器验证清单/分段下载/验签/篡改删除）；全工作区 421 项测试通过。

历史快照（2026-11-23 及更早）中标注「尚未移植」「仅库级」的云端条目均已按上表收敛；仍需在真实环境确认的事项见 `CLOUD-SETUP.md` 末节。

---

## 2026-11-23：工作台重做 & 高级功能落地

用户口径（本轮必须满足）：

- 顶部菜单：`快捷操作` / `高通功能`（= C++ 的高级功能）/ `辅助功能` / `设置`；
  全部**不弹独立功能窗**——要么直接执行并写操作日志，要么把模式切进左侧面板。
- `辅助功能` 只要「设备管理器」+ adb/fastboot 指令：点了**直接出 cmd 框**，不另做界面。
- `快捷操作` 含重启到 FASTBOOT/FASTBOOTD/REC/EDL + 全部工具里的功能，产物只进操作日志。
- 删掉「选择引导」复选框；`资料目录` 压成一行扁输入框；EDL 等模式项移到资料目录**下面**。

### 新增 CLI 子命令（全部在 `kunclient-cli`，UI 只解析 NDJSON）

| 子命令 | 对应 C++ | 安全闸 |
|---|---|---|
| `edl storage-info` | `readStorageInfo()` | 只读（getstorageinfo），容量未知不猜 |
| `edl chip-info` | `readStorageBrand()` | 只读（NOP + configure 报文） |
| `edl read --out <dir> --partition <名>` | `runBackupPartitions()` | 只读 |
| `edl read-version` | `readSystemVersionInfo()` | 只读（super → 物理分区回退） |
| `edl sample` | `verifySampledPartitions` | 只读抽样 |
| `edl erase-part --partition <名> [--no-protect]` | `confirmErase` | **`--yes`** 必填；保护分区默认跳过 |
| `edl format-disk --lun N` | `confirmFormatDisk()` | **`--yes`**；主/备 GPT 保留；容量未知 fail-closed |
| `edl erase-lun --lun N` | `confirmEraseLun()` | **`--yes`**；连分区表一起清 |
| `edl write-gpt --file <gpt_mainN.bin>` | `writeGptToDevice` | **`--yes`**；先在本地解析成合法 GPT 才开串口 |
| `edl baseband-backup --out <dir>` | `backupBasebandPartitions()` | 只读；跳过缺失分区并写日志 |
| `edl oem-unlock` | `enableOemUnlock()` | **`--yes`**；devinfo 偏移 0x1F4，非 0/1 拒绝改写 |
| `edl check-bcb` / `edl clear-bcb` | `requestResidualBcbCheck()` / `confirmClearResidualBcb()` | clear 需 **`--yes`**；只清 0..32 命令区，写后回读确认 |
| `edl factory-reset` | `confirmFactoryReset()` | **`--yes`**；userdata + metadata |
| `edl flash … --keep-data --reboot` | 「保数据」/「自动重启」 | 保留原有 `--yes`；保数据逐条写跳过日志 |

### 新增纯逻辑（可单测）

- `kun-storage::maintenance`：BCB 载荷构造/读取、devinfo 解锁字节、预设分区匹配
  （A/B 槽位归一）、GPT 文件名 —— 移植自 `core/EdlMaintenance.cpp`，7 项测试。
- `kun-ui::edl_job`：CLI 参数组装（`assemble_args`）与 NDJSON 事件翻译；
  7 项测试专门钉住两个曾经的真 bug：**`--package` 被吃掉**、**首轮误带 `--resume`**。

### 尚未收敛

- 真实串口驱动行为（Windows qcusbser）未回归；`edl reboot` 二次握手超时仍是已知缺陷，
  依赖 `--resume` 复用会话规避。
- MTK 页仍走原来的 `cli mtk …`；`快捷操作 → MTK DA/刷写` 只做提示，不假装已实现。

---

## 已完成并通过测试（首轮）

| 模块 | 来源 | 状态 |
|---|---|---|
| `config::paths` | `kc/config/AppStatePaths.cpp`（AppStatePaths：Root/Cache/Legacy/FindExisting/copyDirectory） | ✅ 完成（KUN_STATE_ROOT 可覆盖状态目录，测试用） |
| `config::client_config` | `kc/config/ClientConfig.cpp`（服务器地址解析：环境变量→状态目录→本地→exe 同目录→默认；官方域白名单 + 自定义服务器闸门；HTTP 本地放行/明文拒绝） | ✅ 完成并单测 |
| `config::settings` | `kc/config/AppSettings.cpp/.h`（settings.json 持久化、默认值、migrate v2/v3/v4、resolved_background_path 相似度自愈） | ✅ 完成并单测 |
| `crypto` | `kc/security/{Sha256,Digest,AesGcm}.cpp`（HKDF-SHA256、HMAC-SHA256、AES-256-GCM、SHA-256 hex） | ✅ 完成并单测（RFC 向量） |
| `net::ApiClient` | `kc/net/ApiClient.cpp`（握手 /api/v2/client/handshake → sid+secret → HKDF 子密钥 → AES-GCM 信封；X-Sig-* 签名；30s 超时；401/403/429 分类） | ✅ 完成（诚实差距：ChunkedDownloader 未移植——下载走全量 `download()`；友好错误为文案级映射） |
| `edl_session` | `app/EdlWorker.cpp` 前半段（Programmer 上传 → Firehose 就绪） | ✅ 完成 |
| `billing::Entitlement` | `kc/billing/Entitlement.cpp`（订阅权益快照：fromJson/fromCacheJson/toCacheJson、activeAt 72h 宽限、时钟回拨判定、UI 文案） | ✅ 完成并单测 |

## 真机能力（M2 里程碑）

| 模块 | 状态 |
|---|---|
| `kun-edl::serial`（serialport 真机传输，qcusbser 对齐：921600 8N1、DTR=1/RTS=0、4 MiB 缓冲、50ms 取消切片） | ✅ 完成，需 `--features serial`；CLI 默认启用 |
| `kun-cli edl ping|info|read-gpt|flash|reboot` | ✅ 完成（flash 含 rawprogram 发现/解析/计划/真机 RAW 写入/erase-only 可选）；真机验证待 M2 |
| `kun-storage`：sparse / payload / rawprogram / dynamicsuper / ocdt / sysver / sampler / backup_resume | ✅ 完成（agent 一次移植，43 项测试） |

## 本轮补齐（2026-11-20，均已单测）

| 模块 | Rust 对应 | 状态 |
|---|---|---|
| `auth::SignCodec` / `RememberedCredentials` | `kun-app::auth::{clean_hex,try_parse_bytes,encode_credentials,decode_credentials}` + `kun-app::dpapi` | ✅ 严格 hex/Base64 解析；Windows DPAPI（CURRENT_USER + "KunClient" 描述）实现完成，真实 `credentials.dat` 解密校验通过 |
| `auth::AuthSession` | `kun-app::auth::AuthSession` | ✅ 登录态持有者：失败分类、generation 丢弃迟到结果、60s in-flight 自愈、SIG_* 一轮重试、`KC1.` XOR 落盘/恢复/登出 |
| `billing::SubscriptionService` / `SubscriptionGate` / `MembershipService` | `kun-app::billing_service` | ✅ 闸门快照、未登录拒绝与 notice、缓存预热、套餐/订单/下单/兑换/试用、`KC_SKIP_LICENSE=1` |
| `cloud::FirmwareCatalog` | `kun-app::cloud` | ✅ 双形态 JSON 解析、https 校验、去重、100 条上限、10 条内置官方入口 |
| `net::ChunkedDownloader` | `kun-app::chunked_download` | ✅ 8 段 Range 并发、小文件/不支持 Range 回落、失败清理、取消令牌、`UreqRangeFetcher` 真实实现 |
| `diag::{FlashHistory,FlashStats,SessionLog}` | `kun-app::diag` | ✅ JSONL 追加（500 条上限）、CSV 导出、年度聚合/连续成功/设备指纹、会话日志 |
| `update::{UpdateVerifier,ApplyScript}` | `kun-app::update` | ✅ SHA-256 + ECDSA P-256（失败关闭）、签名清单解析、版本比较、两条 Windows 安装脚本（路径强制反斜杠） |
| `security::EnvReportService`（契约层） | `kun-app::env_report` | ✅ 字段白名单组包、默认关闭（`KUN_ENV_REPORT=1` 才发包）、不自行采集任何系统信息 |
| `tools`（核心纯逻辑） | `kun-app::tools` | ✅ 镜像 magic 探测、ZIP 读取/解压（路径穿越防护）、GPT 差异、表格渲染、刷机队列/回放 |
| `update::UpdateService` 总控 | `kun-app::update_service` | ✅ 清单→版本比较→下载→双层校验→安装脚本；校验失败删包；不擅自执行脚本 |
| 更新签名工具 | `src/rust2/tools/sign-update.mjs` | ✅ 构建机离线 ECDSA-P256 签名；缺私钥/缺包即失败关闭，临时密钥对验签通过 |

## 尚未移植（诚实清单，勿视为完成）

| 模块 | 说明 |
|---|---|
| `tools_extra::{FirmwarePrecheck,AdbGptReader,ShortcutModel,FastbootSizeFallback}` | `kun-app::tools_extra` | ✅ 固件三层预检、GPT 扇区嗅探/磁盘探测纯逻辑、快捷指令文本协议与失败即中止执行器、fastboot 尺寸错误回退计划 |
| `security::EnvReportService` 最小采集层 | `kun-app::env_report` | ✅ `collect_basic_environment()` 只采 OS/arch/app 版本，不含路径/用户/IP/进程/硬件指纹；默认不上报 |
| `app/EdlWorker.cpp` 编排级流程 | 擦除哨兵已移植；多分片擦除整段、backup→flash→verify 全链路、PostRebootWatch 待真机联调时收口。 |
| UI 页面内部 mock | Slint 19 页面与全局读数（版本/订阅/设备状态）已接真实后端；各页面内部读数仍是本地 mock，设备未接真机。 |

## 边界声明

- 所有「未移植」条目**没有假装可用**的代码路径；涉及联网/登录的功能，UI 在没有可用实现时保持禁用或明确提示。
- 真机刷写主链路（Sahara/Firehose 上传、GPT 读写、erase 哨兵、rawprogram 刷写）已经可以在外部 CLI 中端到端运行，但**刷机有风险，Rust 版尚未经真机回归，不得用于生产设备**。

## 配套 crate 状态（非 kun-app）

| Crate | 状态 |
|---|---|
| `kun-core` / `kun-storage` / `kun-edl` / `kun-cli` | ✅ 首轮完成；协议/解析/CLI 测试见 README（14/43/46/6） |
| `kun-mtk` | ✅ BROM/DA 全栈 13 模块，100 项测试；真机未回归 |
| `kun-ui` | ✅ Slint 19 页面全部交付，`cargo check/build` 通过；页面数据仍为本地 mock |
| `kun-server` | ✅ axum `/api/*` 平移；12 项测试（health、签名守卫、登录成败、JWT、订阅 401、发码限流、1/8 MiB 体积上限、/api 404）；release 构建 + 独立进程 health 200 |
| `kun-website` | ✅ 首页/下载/changelog/法务/404，19 项测试；资产内嵌 + CSS 指纹 immutable |

服务端真机/线上联调：Rust 服务端已于 2026-11-20 部署到 `kunawa.cn`（只读接口与静态页全绿，Node 停机保留 + DB 备份可回滚）；登录/验证码/下单/支付回调等写链路仍需真实流量观察。
