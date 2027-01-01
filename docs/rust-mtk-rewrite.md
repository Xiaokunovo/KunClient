# Rust 重写 — MTK 模式（BROM/DA）协议栈

> 2026-12-20：`kun-mtk` 协议层按 **penumbra 1.1.0** 的协议流程重写；`kun-cli mtk` 与
> `kun-ui` 的 MTK 模式（分区表 / 读分区 / 擦分区 / 写分区）同步接线。
>
> ⚠️ **真机验证仍未做**：本次改动只经过单元测试 + 脚本端口（`ScriptedPort`）回放验证，
> 未连接真实 MTK 设备。真机验证步骤见文末。

## 1. 许可与来源声明

- 本项目（KunClient）使用 **GPL-3.0-only**。
- 参考实现 penumbra 1.1.0 使用 **AGPL-3.0-or-later**。两者不兼容，因此本次重写
  **只参考协议流程、命令码、常量与帧布局**，不复制其源码、注释或命名；全部模块均为
  独立实现（各模块文档头亦注明「协议行为参考 penumbra 1.1.0 … 独立实现，未拷贝其源码」）。
- `storage.rs` / `boot_control.rs` / `exploit.rs` / `crypto.rs` 是早先按「参考 penumbra
  的协议语义、不复制源码」原则写成的解析模块（含合规声明），本次保留原逻辑；仅在
  `storage.rs` 末尾追加了 `XmlStorageInfo`（XML DA 读回的存储信息枚举）。

## 2. 分层结构（`crates/kun-mtk/src`）

| 层 | 模块 | 职责 |
| --- | --- | --- |
| 端口 | `port/`（`Port` trait、`ConnectionType`、`CancelToken`、`SerialPort`）、`usb.rs` | 字节流抽象；串口（`serial` feature）与 LibUsb 直连（`usb` feature） |
| BROM | `connection.rs` | BROM 握手（`0xA0` 同步序列）、读硬件码/版本/SoC ID、`SEND_DA` / `JUMP_DA` |
| DA 文件 | `da_file.rs` | `MTK_DOWNLOAD_AGENT` / `MTK_DA_v6` 解析、按 hw_code 选 DA1/DA2、提取 preloader 的 EMI 段 |
| DA 协议 | `da/xflash*.rs`（XFlash 二进制协议）、`da/xml.rs`（XML V6 文本协议）、`da/mod.rs`（`RebootMode`） | 帧收发、`read_flash` / `write_flash` / `erase_flash` / `download_partition` / `format_partition`、DA 引导后续（stage1 同步、EMI、boot_to、SLA） |
| 设备信息 | `devinfo.rs`、`gpt.rs` | eMMC / UFS 信息解析、`DaInfo`、`DevicePartition`；PGPT / SGPT 解析、默认物理分区与 preloader 备份分区 |
| 会话 | `session.rs` | `DaSession`（统一封装 XFlash / XML）、`BootConfig`、`boot_with_da`（握手后自动按 DA 类型分叉）、分区表缓存与按名查找、`PaddedReader`（写分区不足 size 时补 0） |
| 编排 | `worker.rs` | `MtkWorker`：一次命令的完整生命周期（开串口 → BROM → DA → 操作 → 关闭/重启），任务校验、日志/进度回调、临时文件原子提交 |

### 2.1 penumbra 对照表

| penumbra 1.1.0 | kun-mtk 新实现 | 说明 |
| --- | --- | --- |
| `connection/`（BROM 握手、SEND_DA/JUMP_DA） | `connection.rs` | 同步序列、硬件码/版本读取、DA 上传/跳转参数布局一致 |
| `da/dafile.rs` | `da_file.rs` | DA 文件头（magic/region/分片表）解析；DA1/DA2 选择规则一致；去掉 DA2 尾部签名的处理一致 |
| `da/protocol.rs` 的公共 `RebootMode` | `da/mod.rs` | 重启模式与 `bootup` 参数 |
| `da/xflash/xflash_lib.rs` | `da/xflash.rs` + `da/xflash_boot.rs` | 帧格式（`0x5A`/`0xA5` 头、长度、校验）、`stage1_sync`、`handle_emi`、`boot_to`、`handle_sla`、命令级错误不 poison 帧同步 |
| `da/xflash/da_protocol.rs` | `da/xflash.rs` + `da/xflash_flash.rs` | 分区读写擦、`download_partition` / `upload` / `format`、shutdown / reboot |
| `da/xflash/flash.rs`、`cmds.rs`、`storage.rs` | `da/xflash_flash.rs`、`types.rs`、`da/xflash_boot.rs` | 命令码与存储信息字段（eMMC 72B+ / UFS 32B）布局一致；UFS 的 `part_type = LU 序号 + 1`（`UFS-LU2` 即默认 LU）与 penumbra 真机口径一致 |
| `da/xml/xml_lib.rs`、`da_protocol.rs`、`cmds.rs`、`flash.rs`、`storage.rs` | `da/xml.rs`、`storage.rs`（`XmlStorageInfo`） | XML V6 文本命令、ACK 生命周期、分段上传/下载、`read_ack` 对 `ERR!` 按命令级错误处理（不 poison 会话） |
| `core/storage/*`（GPT 解析） | `gpt.rs` | 512..8192 扇区探测、PGPT（头在扇区 1）/ SGPT（头在最后扇区、条目在开头）双布局、UTF-16LE 分区名 |

### 2.2 与旧实现的关键差异

- 旧 `brom.rs` / `transport.rs` / `xflash.rs` / `xml_da.rs` / `xml_session.rs` / `device_session.rs` 已删除，
  协议层统一为 `port → connection → da（XFlash | XmlDa）→ session → worker`。
- 帧级损坏才 poison 会话（`is_healthy() == false`），命令级 `ERR!`/非零状态不再让会话失效；
  `MtkWorker` 在会话不健康时会关闭并按最新 USB 设备重新握手（或提示重新插拔）。
- `XFlash::upload_stage1(&mut self)` 不再接收 `Connection`：`SEND_DA` / `JUMP_DA` 由 `session::boot_with_da` 在交出端口前完成。
- 擦除/写入按**分区名**（`job.partition` / `--partition`）优先：由 DA 侧真实分区表定位，写入长度超过分区大小时在预检阶段拒绝。

## 3. CLI（`kunclient-cli mtk`）

| 命令 | 说明 | 许可闸门 |
| --- | --- | --- |
| `mtk scan` | 扫描 MTK 端口（BROM / preloader / DA 阶段） | 只读 |
| `mtk da --file <DA>` | 解析 DA 文件（含 hw 列表 / 协议类型） | 只读 |
| `mtk info --port <COMx> [--da <DA>] [--preloader <f>] [--auth <f>]` | BROM 握手；带 `--da` 时引导 DA 并输出 `hwCode/hwSubCode/hwVersion/swVersion/socId/daVersion/connectionAgent/storage/protocol` | 只读 |
| `mtk partitions --port <COMx> --da <DA> [--preloader <f>]` | 读设备分区表（preloader×2 + PGPT/SGPT；读不到 GPT 时给默认物理布局），输出 `mtkPartitions` 事件 | 只读 |
| `mtk read --port <COMx> --da <DA> --partition <名> --out <文件>` | 按分区名读回镜像 | 只读 |
| `mtk read --port … --addr <地址> --size <长度> [--region <区域>] [--storage emmc\|ufs] --out <文件>` | 按地址读回区域（`--region` 决定目标分区类型） | 只读 |
| `mtk erase --port <COMx> --da <DA> --partition <名>[,…] --yes` | 按名擦除（`preloader` / `preloader_backup` / `PGPT` / `SGPT` 受保护，拒绝擦除） | 需 `--yes` + 订阅许可 |
| `mtk reboot --port <COMx> --da <DA> [--mode normal\|home\|fastboot]` | 按模式重启 | 只读 |
| `mtk flash --port <COMx> --da <DA> --jobs <jobs.json> [--preloader <f>] [--auth <f>] --yes` | 批量写入；jobs 每项 `{name, partition, file_path, addr, size, region}`（`partition` 非空时按名写，否则按 `addr`/`region` 写） | 需 `--yes` + 订阅许可 |
| `mtk gpt-parse / bootctrl / seccfg / rpmb --file <镜像>` | 本地镜像只读解析（`gptParse` / `bootctrl` / `seccfg` / `rpmb` 事件） | 只读 |

公共开关：`--baud <n>`、`--compat`（包间隔 3ms）、`--verbose`（DA 日志 DEBUG；BROM 下强制 INFO）、
`--usb-log`（DA 日志走 USB）、`--xml`（强制 XML V6）、`--auth <file>`（SLA 认证/签名）。

## 4. UI（`kun-ui`，MTK 模式）

- 顶栏「MTK 刷机」直接切到工作台的 MTK 模式（`wb-mode` / `wb-port` 存在 `AppWindow` 上，切换页面不丢模式与端口）。
- 连接行：MTK 模式显示端口下拉（`MtkBridge.ports`，由「检测 MTK 端口」后台枚举填充并自动选中第一个）
  与连接状态文字（`MtkBridge.device-stage`：未检测 / 已检测到 N 个设备 / 已连接 · 协议）。
- 引导文件卡片（分区表上方）：DA / Preloader / Auth 三行路径框直接回显 `MtkBridge.da-path` /
  `preloader-path` / `auth-path`，点整行即可重新选择（`PathBox` 的 `single-click`）。
- 固件目录：「选刷机包」在 MTK 模式走 `m:mtk-pick-dir`（系统文件夹框，后台弹出），选完自动识别
  `MTK_AllInOne_DA*.bin` / `preloader*.bin` / `scatter*.txt`，回填路径并立刻把 scatter 分区铺进左侧分区表；
  「自动识别」走 `m:mtk-auto-detect` 对已有目录重新识别。
- 选项行：「保数据」（刷写跳过 `userdata` / `metadata` 及 `_a` / `_b` 槽位）、「保护分区」、「自动重启」
  （刷写成功后 `mtk reboot --mode normal`）、「XML 协议」（强制 XML V6，`--xml`）；移除误导的「生成XML」「修复OP底层」。
- 设备动作菜单（分组）：读取设备信息（BROM+DA）/ 读分区表 / 读分区 / 擦分区 / 解析 DA 文件 /
  重启到系统 / 重启到 Fastboot / GPT 解析 / bootctrl / seccfg / RPMB。
- 信息格：MTK 模式第一行显示 芯片 / 硬件码 / 引导版本 / 协议，第二行显示 存储类型 / 分区表 / 当前槽位 / 安全锁。
- 后台执行：所有 MTK 设备动作（扫描、设备信息、分区表、读/擦分区、刷写、重启、DA 解析等）都在
  后台线程执行 `kunclient-cli mtk …` 并以 NDJSON 流式写日志/进度，`MTK_BUSY` 防重入并压暗动作区；
  串口任务不支持中途停止，点「停止」只提示不中断。
- 分区表：MTK 模式也显示左侧分区表（`has-table()` 加入 `"MTK"`）。
  - 「读分区表」→ 先 `mtk partitions`（设备 GPT）；失败或未连接时回退本地 scatter 解析。
  - 「读分区」→ 勾选分区逐个 `mtk read --partition … --out <state>/mtk-dumps/<名>.img`，并把输出路径回填到该行镜像列。
  - 「擦分区」→ 保护分区护栏（`preloader` / `preloader_backup` / `PGPT` / `SGPT` 直接拒绝）+ 二次点击确认 + `mtk erase --yes`。
  - 「写分区」→ scatter 生成 jobs（新增 `partition` 字段）→ `mtk flash --yes`（带 `--preloader` / `--auth` / `--xml`）。
- `mtk_readings.rs`：解析 `mtkPartitions`（设备分区表 → `MtkBridge` 分区列表 / 存储类型 / 状态文案）
  与 `mtkInfo`（芯片 / 硬件码 / 引导版本 / 协议 / 存储类型 / 连接阶段）。

## 5. 测试

- `cargo test -p kun-mtk`：协议层单测（帧编解码、握手、DA 文件、XFlash/XML 指令序列、storage/devinfo 解析、
  GPT（PGPT/SGPT）、会话分区表合并、worker 任务校验）；`tests/compliance_contract.rs` 保持通过。
- `cargo test -p kun-cli -p kun-ui`：CLI / UI 契约测试（`mtk_mode_contract.rs` 覆盖端口下拉、路径回显、
  目录自动识别、设备信息/重启菜单、真实选项开关、后台执行、顶栏切模式；`mtk_readings_contract.rs` 覆盖 `mtkInfo` 解析约束）。

## 6. 真机验证步骤（未做，待在真机执行）

1. **端口扫描**：设备进 BROM（断电后按住音量键插 USB，设备管理器出现 `MediaTek USB Port`），
   运行 `kunclient-cli mtk scan`，确认能看到 BROM 阶段设备与 COM 口。
2. **BROM 握手 + DA 引导**：
   `kunclient-cli mtk info --port COMx --da <MTK_AllInOne_DA.bin> --preloader <preloader.bin> --verbose`
   - 确认 `hwCode` / `socId` 与机型一致；`protocol` 为 `XFlash` 或 `XML`（DA 头 `MTK_DA_v6` 决定）；
   - 若停留在 BROM 报「DA 引导失败（BROM 握手是成功的）」：检查 DA 是否匹配 hw_code、preloader EMI 段是否可用，
     必要时带 `--auth <签名文件>`（SLA 未启用时应自动跳过）。
3. **分区表**：`kunclient-cli mtk partitions --port COMx --da <DA> --preloader <preloader.bin>`，
   核对 `preloader` / `preloader_backup` / `boot` / `userdata` 等分区大小与官方 scatter 一致。
4. **只读回读**：`kunclient-cli mtk read --port COMx --da <DA> --partition boot --out boot_dump.img`，
   校验镜像头部（Android boot magic）与大小；再抽测一次按地址读（`--addr/--size/--region`）。
5. **重启**：`kunclient-cli mtk reboot --port COMx --da <DA> --mode normal`，确认设备正常开机。
6. **破坏性操作（可恢复备份后再做）**：先备份同一分区，再 `mtk erase --partition <非关键分区> --yes`，
   再 `mtk flash --jobs jobs.json --yes` 写回并回读比对；确认保护分区被拒（`mtk erase --partition preloader --yes` 应报错退出）。
7. **UI 端**：MTK 模式选好端口 / DA / preloader → 「读分区表」出表 → 勾选分区「读分区」→ 「擦分区」「写分区」走二次确认。
8. 记录真机结果后再更新 `docs/rust-real-hardware.md` 的「MTK 真机验证仍未做」状态。