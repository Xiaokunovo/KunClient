# 真机回归测试报告 — 1.0.0 beta（2026-11-28 构建）

> 日期：2026-11-28　执行：OpenCode agent　授权：用户明确选择「完整矩阵（含破坏性）」
> 边界：**仅 EDL / 高通链路**。本机无 MTK 设备、无 OPPO VIP 三件套，MTK / VIP 未纳入本轮。

---

## 1. 被测对象与环境

| 项 | 值 |
|---|---|
| 被测版本 | `1.0.0 beta`，构建 `20261128`（Rust 全量重写工作区） |
| 被测二进制 | `src/rust2/dist/KunClient-Rust-1.0.0-beta-20261128/bin/kunclient-cli.exe`（`--version` = `1.0.0-beta`） |
| 真机 | Lenovo TB-J607F（小新 Pad Plus 2021），serial `a324840b` |
| 芯片 / 存储 | MSM `001630e1`，UFS 123.37 GB，Micron `MT128GASAO4U21 0106`，6 个 LUN |
| EDL 端口 | `COM3`（Qualcomm HS-USB QDLoader 9008，VID 05C6 / PID 9008） |
| 固件包 | `G:\123pan\Downloads\...TB-J607F..._qpst`（6× rawprogram，75 个写入条目） |
| Programmer | 包内 `prog_firehose_ddr.elf`（763632 字节） |
| 测试前状态 | 设备已在 Android（ADB 可见）；先备份再进入 EDL |
| 原始数据备份 | `dist/regression-20261128/gpt-backup/`（6 LUN GPT）+ `sensitive/devinfo-20261128-185453.bin` |

全程 NDJSON 证据落在 `dist/regression-20261128/`，每条命令一个文件。

---

## 2. 结果总览

| ID | 用例 | 类型 | 结果 | 关键证据 |
|---|---|---|---|---|
| A1 | `edl ports` 枚举 | 只读 | ✅ PASS | 识别 COM3 = QDLoader 9008 |
| A2 | `edl ping`（仅开端口） | 只读 | ✅ PASS | `pong:true` |
| A3 | `edl ping --programmer` Sahara 握手 | 只读 | ✅ PASS | Sahara v2；8 MiB configure 被拒→自动降 1 MiB 重试成功；6 LUN / UFS 识别正确 |
| A4 | `edl info --resume` 二次握手 | 只读 | ✅ PASS | `pong:true`——历史已知缺陷「二次握手超时」在本构建上确认已修复 |
| A5 | `edl read-gpt` × 6 LUN | 只读 | ✅ PASS | 分区数 13/2/2/3/61/5（共 86），全部落盘备份 |
| A6 | `edl storage-info --resume` | 只读 | ✅ PASS | 6 LUN 容量、4096 扇区、UFS/型号正确 |
| A7 | `edl chip-info --resume` | 只读 | ⚠️ PARTIAL | 仅 `type/sectorSize/lun0Bytes` 有值；`brand/model/msmId/product` 为空（见发现 F4） |
| A8 | `edl read-version --resume` | 只读 | ✅ PASS | Lenovo TB-J607F / Android 11 / ZUI 12.6.142 / patch 2021-06-01 |
| A9 | `edl flash --dry-run` | 只读 | ✅ PASS | 75 条目；6 条动态扇区延迟到设备端解析；5 条空 filename 擦除按安全口径跳过 |
| B1 | `edl baseband-backup` | 备份 | ❌ FAIL | 默认 LUN0 无基带分区，命令不跨 LUN（F2） |
| B2 | `edl sens-read devinfo --lun 4` | 备份 | ✅ PASS | 4096 字节，敏感分区备份成功 |
| B3 | `edl sens-read persist --lun 0` | 备份 | ❌ FAIL | 8 MiB 读取 vs 4 MiB 缓冲，超时并把设备卡死（F1，最严重） |
| C1 | `edl check-bcb --resume` | 只读 | ✅ PASS | BCB 干净，无残留启动命令 |
| C2 | `edl clear-bcb --yes` | 写 | ✅ PASS | 无残留时正确 no-op（`cleared:false`） |
| C3 | `edl erase-part --persist --metadata --yes` | 写 | ✅ PASS | 保护分区 `persist` 被正确跳过；`metadata` 擦除 16 MB；5 点哨兵中 3 点擦前全零、2 点变化 → 校验通过 |
| C4 | `edl oem-unlock` | 写 | ❌→✅ | 默认 LUN0 找不到 devinfo（F3）；加 `--lun 4` 后成功，字节 0x1f4 置 1，重启 ACK |
| C5 | 重新握手（解锁重启后） | 只读 | ✅ PASS | Sahara 正常 |
| C6 | `edl sens-write devinfo` 恢复 | 写 | ✅ PASS | 写回原始备份，`verified:true`——解锁改动已完全回滚 |
| C7 | `edl format-disk --lun 1 --yes` | 写 | ✅ PASS | 1980 扇区（≈7.7 MB），主备 GPT 保留 |
| C8 | `edl erase-lun --lun 2 --yes` | 写 | ✅ PASS | 整盘 2048 扇区清零（含 GPT） |
| C9 | `edl write-gpt --lun 2 --yes` | 写 | ✅ PASS | 34 扇区 GPT 写回；C9b 回读确认 `xbl_b/xbl_config_b` 恢复 |
| C10 | `edl factory-reset --yes` | 写 | ✅ PASS | `metadata` + `userdata` 擦除成功 |
| C11 | `edl flash --yes --reboot` | 写 | ❌→✅ | 首次因设备已在 Firehose 而 Sahara 超时（F5）；加 `--resume` 后成功 |
| C11b | `edl flash --resume --yes --reboot` | 写 | ✅ PASS | **75 条目全部写入**，GPT Patch 应用 54 条，fixgpt（主备同步+CRC）成功，setbootablestoragedrive，重启到系统；140.4 s |
| 终态 | ADB 开机验证 | 只读 | ✅ PASS | `sys.boot_completed=1`，model / Android / 完整版本号均与刷机包一致 |

**统计**：成功 19 项，部分通过 1 项，失败 2 项（均已在下方定位为产品缺陷），2 项经正确参数复跑通过；设备最终恢复出厂固件正常开机。

---

## 3. 发现（按严重度）

### F1 🔴 `sens-read` 大分区读取会卡死 Firehose，必须物理级恢复

- 现象：`edl sens-read --partition persist --lun 0` 请求 8,388,608 字节，报
  `等待设备数据超时（需要 8388608 字节，缓冲区仅 4194304 字节）`。此后：
  - 所有串口写入返回 0 字节；`edl ping --programmer` 报「Sahara 状态机唤醒后仍未收到 Hello」；
  - `edl reset` 报 `failed to write whole buffer`；
  - 设备仍停留在 9008（COM3 存在），但完全不响应。
- 恢复过程：用 .NET SerialPort 连续排空 **24,804,446 字节**残留数据后，`edl reset` 才成功发出
  `power=reset`；设备重启到 Android 用时约 50 秒。
- 根因判断：`read_to_byte_array` 一次性申请/等待整个分区大小，传输层缓冲上限 4 MiB；
  超时后设备仍在推送剩余数据，Firehose 状态机失去同步，普通重连无法恢复。
- 建议：敏感分区读取按 ≤1 MiB 分块并逐块落盘/校验；超时后主动排空端口并重建会话；
  对 >4 MiB 分区给出明确的能力说明而不是直接超时。

### F2 🟠 `baseband-backup` 不跨 LUN，在无板载基带 LUN 的机型上恒失败

- 现象：TB-J607F 的 `modem/bluetooth` 在 LUN4，`modemst1/modemst2/fsg/fsc` 在 LUN5；
  命令固定用默认 `--lun 0`，输出 `没有找到基带相关分区`。
- 建议：按预设名单在 0..5（或设备上报的 LUN 数）上扫描并合并结果。

### F3 🟠 `oem-unlock` 默认 LUN0，找不到 devinfo

- 现象：同 F2，`devinfo` 在 LUN4；不带 `--lun` 时报 `未找到 devinfo 分区`。
  带 `--lun 4` 后功能完全正常。
- 建议：自动定位 `devinfo` 所在 LUN，不要让用户猜。

### F4 🟡 `chip-info --resume` 身份字段全空

- 设备已在 Firehose 时走 `--resume` 跳过 Sahara，`brand/model/msmId/product` 均无值；
  同样信息在 A3 的 `device` 事件里是有的。建议 Firehose 侧补身份查询或缓存会话身份。

### F5 🟡 `flash` 在设备已处于 Firehose 时的报错不具备可操作性

- 不带 `--resume` 时直接 Sahara 超时，日志不提示「设备已在 Firehose，请加 --resume」。
  文档虽写明该参数，但现场误用成本较高。建议在 Sahara 超时分支加一句引导。

### 非缺陷（预期行为，记录备查）

- configure 首次申请 8 MiB 被 loader NAK（支持 1 MiB）→ 自动降档重试成功：符合设计。
- `--dry-run` 中 6 条 `NUM_DISK_SECTORS` 动态扇区延迟到设备端解析、5 条空 filename
  擦除条目被跳过：与 C++ 版安全口径一致。
- 擦除 5 点哨兵中有 3 点擦前即为全零 → 判定「无证明力」但依靠其余 2 点通过校验：
  与 2026-11-18 修复口径一致，真机行为符合预期。

---

## 4. 恢复与终态

- 所有破坏性用例之后执行了 **完整 75 条目刷机 + fixgpt + 重启**，覆盖 C3/C7/C8/C9/C10/C4b
  造成的全部改动（包括已回滚的 devinfo）。
- 终态 ADB：`ro.product.model=Lenovo TB-J607F`、`ro.build.version.release=11`、
  `ro.build.display.id=TB-J607F_CN_WIFI_USER_Q00010.0_R_ZUI_12.6.142_ST_210801`、
  `sys.boot_completed=1`。设备已恢复到可用出厂固件。
- 备份留存：`dist/regression-20261128/gpt-backup/`、`sensitive/`（两份 devinfo，写前/写后），
  另 `dist/preflash-backup-20261128/` 为当日刷前备份。

---

## 5. 未覆盖

- **MTK BROM/DA 真机**：本机无 MTK 设备，未执行。
- **OPPO VIP 三件套**：该机型/包无 Digest/Sign，`edl vip` 未执行。
- **UI（kun-ui）层**：本轮只验证 CLI 真机链路；UI 的 ActionBridge 调用属于下一轮。
- **线上写链路**（登录/支付）：不在本轮范围。

---

## 6. 结论

`1.0.0 beta`（2026-11-28）的 **EDL 真机主链路（探测→握手→读表→预检→擦/写/格式化/整盘清零→
GPT 写回→恢复出厂→整包刷写+fixgpt+重启→开机验证）在 TB-J607F 上实测可用**，历史重点修复项
（`--resume` 二次握手、configure 降档、擦除多点哨兵、fixgpt）均得到真机证据支持。

但发现 2 个功能性缺陷（F2/F3：跨 LUN 发现缺失）、1 个高危健壮性缺陷（F1：大分区读卡死设备）
和 2 个可用性问题（F4/F5）——**五项均已在同日修复并真机复验**，见下节。

---

## 7. 修复与复验（2026-11-28 晚）

修复版 CLI 已部署到 `src/rust2/dist/KunClient-Rust-1.0.0-beta-20261128/bin/kunclient-cli.exe`，
原版备份为同目录 `kunclient-cli.exe.bak-pre-regression-fix`。

| 编号 | 修复内容 |
|---|---|
| F1 | `kun-edl::firehose` 新增 `READ_CHUNK_CAP = 1 MiB`，RAW 读请求取 `min(maximum_payload, cap, 剩余)`；新增 `set_maximum_payload()`；CLI `Conn` 保存 configure 协商结果，所有命令统一经 `firehose_for()` 建客户端；`edl reset` 写复位前先排空串口残留（上限 64 MiB） |
| F2/F3 | 新增 `target_luns()` / `find_partitions_across_luns()` / `find_partition_across_luns()`；`baseband-backup`、`oem-unlock`、`sens-read`、`sens-write` 不再固定 LUN0（`--lun` 仍可显式限制） |
| F4 | `chip-info --resume` 输出 `identityComplete:false` 与 `note`，明确 Sahara 身份字段不可用 |
| F5 | Sahara 握手失败时追加提示「改用 --resume；仍不行先 edl reset」 |

新增回归测试：kun-edl `raw_read_is_chunked_below_serial_fill_budget`（模拟 4 MiB 填充预算的传输层，断言 8 MiB 读拆成 8×1 MiB）、
`set_maximum_payload_ignores_invalid_values`；kun-cli `target_luns_scans_all_ufs_by_default_and_honors_override`、
`raw_read_chunk_cap_below_serial_budget`。`cargo test --workspace` **435 项全绿**。

真机复验（TB-J607F / COM3，证据在 `dist/regression-fix-verify-20261128/`）：

| 用例 | 结果 | 证据 |
|---|---|---|
| `sens-read persist`（32 MB，原先必卡死） | ✅ PASS，36.0 MiB/s，32 MB 完整落盘，设备未卡死 | `V3-F1-sens-read-persist.ndjson` |
| `baseband-backup`（不带 `--lun`） | ✅ PASS，跨 LUN 找到 8 个文件：LUN4 的 `modem_a/b`、`bluetooth_a/b`，LUN5 的 `modemst1/2`、`fsg`、`fsc`（含 204 MB 与 120 MB 大分区，均完整回读） | `V2-F2-baseband-backup.ndjson` |
| `oem-unlock`（不带 `--lun`） | ✅ PASS，自动定位 devinfo 于 LUN4，解锁 + 重启 ACK | `V6-F3-oem-unlock-no-lun.ndjson` |
| `sens-write devinfo` 回滚（不带 `--lun`） | ✅ PASS，定位 LUN4，写回后逐字节校验一致 | `V7-F3-restore-devinfo-no-lun.ndjson` |
| `chip-info --resume` | ✅ PASS，输出 `identityComplete:false` + 明确提示 | `V1-F4-chip-info-resume.ndjson` |
| `flash` 不带 `--resume`（设备已在 Firehose） | ✅ PASS，Sahara 失败同时给出可操作提示 | `V4-F5-flash-no-resume.ndjson` |
| 终态 | ✅ `Lenovo TB-J607F` / Android 11 / `sys.boot_completed=1`，OEM 解锁改动已回滚 | — |

**结论**：5 项发现全部关闭；测试版 EDL 真机链路在修复后再次跑通，设备恢复可用出厂固件。

---

## 9. UI 层调用（ActionBridge）真机测试

> 被测对象：`kun-ui.exe`（busybox —— 按钮以「当前 exe `edl …`」方式调 CLI）以及
> `edl_bridge::run_ui_command()`（工作台按钮实际调用的桥接函数，负责自动端口、
> 从资料目录发现引导、`write`/`erase` → `flash` 映射与 `--yes` 注入、NDJSON 解析）。

为让按钮路径可被测试，`edl_bridge::cli_exe()` 增加了**仅测试构建生效**的
`KUN_CLI_TEST_EXE` 覆盖，并新增 hardware-gated 用例 `ui_bridge_real_device_matrix`，
直接调用 `run_ui_command`（而不是绕开它去跑 CLI）。

**结果：8/8 通过（2.33 s）**：

| 按钮等价命令 | 结果 | 覆盖的桥接逻辑 |
|---|---|---|
| `edl ports` | ✅ | 端口枚举 → NDJSON 解析 |
| `edl ping --port COM3` | ✅ | 端口透传 |
| `edl info --package <固件目录>`（不给 `--programmer`） | ✅ | **资料目录自动发现引导** + Sahara 握手 |
| `edl read-gpt --port COM3 --resume --lun 4 --package …` | ✅ | `--output gpt-<端口>.bin` 自动拼接 |
| `edl write --dry-run --port COM3 --resume --package …` | ✅ | **`write` → `flash` 映射 + `--yes` 注入**（带 `--dry-run`，未写设备） |
| `edl erase --dry-run --port COM3 --resume --package …` | ✅ | **`erase` → `flash --erase` 映射**（带 `--dry-run`，未写设备） |
| `edl chip-info --port COM3 --resume` | ✅ | F4 提示透传到 UI 状态 |
| `edl reset --port COM3` | ✅ | 透传复位 |

### 新发现并修复：F6 🔴 UI 自动端口选中无设备的 COM1

- 现象：`edl ports` 返回 COM1（无设备的「通信端口」）与 COM3（9008 真机），
  `available_ports()` 保持原顺序，`scan-ports` 与 `first_port()` 都取 `first()`，
  于是 UI 默认选中 **COM1** 并提示「发现串口 COM1」；不带 `--port` 的后续动作会打到空口。
- 修复：`available_ports()` 按 **9008 / QDLoader / Qualcomm 优先**排序（稳定排序），
  `first_port()` 与 `scan-ports` 随之拿到真机端口；`--lun`/端口显式传入仍优先。
- 测试：新增 `edl_port_ranking_prefers_qualcomm_9008` 单测，`cargo test -p kun-ui` **14 + 6 项全绿**。
- 复验状态：F6 修复已编进 release UI 并部署到 beta 目录（原版备份 `kun-ui.exe.bak-pre-ui-bridge-fix`）。
  修复后的真机复跑准备阶段，设备执行 `adb reboot edl` 后未再枚举（系统侧只剩 COM1，
  Qualcomm VID 的设备实例全为 Unknown/未连接），因此**未能在真机上重跑最后一遍**；
  F6 之前的 8 项桥接全矩阵已通过，F6 本身由单测覆盖。设备重新插拔/上电后可按
  `KUN_CLI_TEST_EXE=<kun-ui.exe> KUN_HW_EDL_PORT=COM3 KUN_HW_FIRMWARE_DIR=<包目录>`
  执行 `cargo test -p kun-ui -- --ignored ui_bridge_real_device_matrix --nocapture` 复验。

---

## 10. 重启菜单通道修正（2026-11-29）

用户指出「一键重启」菜单没有真正调用 adb/fastboot，并要求按通道分工：
**快捷操作 → adb/fastboot，高通功能 → 补 EDL**。

### F7 🔴 快捷操作：探测不到设备就早退，工具根本没被调用

- 根因：`reboot_chain()` 先 `adb_devices` / `fastboot_devices` 探测，两者都为空就直接返回
  「没有在线设备」，**adb/fastboot 命令一次都没执行**。当前测试机 ADB/Fastboot/COM3 全离线，
  点菜单自然「没反应」。
- 修复：探测只用于给 adb 加 `-s <serial>` 和写诊断日志，**不再早退**；
  无条件先执行 `adb …`，失败再执行 `fastboot …`，把两条工具的原始结果与退出码一起回显。
  抽出可注入执行器的 `reboot_chain_with()`，新增 3 项单测：
  - `reboot_args_cover_all_five_targets`（5 种目标的 adb/fastboot 参数）
  - `reboot_always_invokes_adb_then_fastboot_fallback`（无设备时两个工具都被真实调用，含 EDL 的 `oem edl` 兜底）
  - `reboot_adb_success_skips_fastboot_and_uses_serial`（带 `-s` 且 adb 成功不调 fastboot）
- 顺带修复：3 处 `WORKBENCH_CTX` 回调对已取得的 `MutexGuard` 再次 `.lock()` 的编译错误。

### F8 🟠 高通功能：补 EDL 重启通道

- 新增 CLI `edl reboot-to --target system|recovery|fastbootd --yes`：
  跨 LUN 定位 `misc`，写 BCB（`boot-recovery` / `boot-fastboot`；`system` 清 BCB），
  **写后回读逐字校验**，确认后再发 Firehose `power reset`。回读不符直接报错并提示勿重启。
- 高通功能菜单新增 3 项：`EDL 重启到系统` / `EDL 重启到 Recovery` / `EDL 重启到 FastbootD`，
  走 `submit_edl` 后台调度，与快捷操作的 adb/fastboot 通道互补。
- 单测：`reboot_to_validates_before_touching_device`（缺目标 / 未知目标 / 缺 `--yes` 均在开串口前拦下）。

### 验证与状态

- `cargo test --workspace` **445 项全绿**（含上述 4 项新回归测试；1 个硬件用例按需运行）。
- 修复版 CLI/UI 已重新构建并部署到 `beta-20261128/bin`；`reboot-to` 非法参数在真机上未连接时被正确拒绝（exit 2）。
- ⚠️ 真机验证仍受限于设备离线：adb/fastboot 重启路径与 EDL `reboot-to` 的写 BCB + 复位
  都得等设备重新插拔/上电后实测。**已发布的 `20261128-r2` 打包产物早于本轮修复，不含 F7/F8**。

---

## 11. 「MI 踢 EDL」移植 C++ FDL 流程（2026-11-29）

用户指出快捷操作的「MI 踢 EDL」应当是 C++ 版的 FDL 入口，而不是简单 `adb reboot edl`。

### 实现

把 C++ `XiaomiEdlPage::runFlowCore()` 的完整流程移植进 Rust：

1. `fastboot devices` 找端口；
2. `fastboot getvar unlocked` —— `yes` 表示 BL 已解锁，跳过签名；
3. `fastboot getvar token` 读 blob（C++ `grepVar` / `extractBlob` 同口径：token → blob → 最长 hex → 原文）；
4. 弹出 FDL Auth 窗展示 blob，用户粘贴 sig（十六进制或 Base64）；
5. **只把 sig 字节**写进 `%TEMP%\KunClient\sign.bin`（不拼 blob，否则设备验签失败），
   `fastboot stage <tmp>` 后立刻删临时文件；
6. `fastboot oem edl`，然后**以 9008 端口是否出现为唯一判据**（退出码不可靠），最多等 30 s。

新增 CLI：`edl fdl-mi --phase token`（只读，输出 `fdlToken{serial,unlocked,blob}`）与
`edl fdl-mi --phase enter --sig <...> --yes`（写操作）。新增 Slint `FdlDialog.slint`
（blob 展示 + sig 输入），`kick-edl-mi` 菜单改为启动这条流程。

### 测试与状态

- 新增 `fdl_parses_getvar_and_sig_formats` 单测（grepVar / extractBlob / hex / 带分隔符 hex / Base64 / 非法输入）。
- `cargo test --workspace` **449 项全绿**；修复版 CLI/UI 已重新构建并部署到 beta 目录。
- CLI 实测：无 Fastboot 设备时 `fdl-mi --phase token` 干净报 `未检测到 Fastboot 设备`（exit 2）。
- ⚠️ 完整 FDL 流程（读真实 blob → 签名 → stage → 9008）需要小米真机在 Fastboot 模式，
  当前设备离线，**未真机实测**；`20261128-r2` 打包产物同样不含本改动。

---

## 12. 一键重启仍不可用 — 卡死与 EDL 回退（2026-11-29）

F7 之后用户反馈「重启还是没法用」。定位到两个真实原因：

1. 🔴 `adb reboot` 在这台设备上通过 `Command::output()` 调用时**永不返回**（设备断链时
   管道不关闭），而 F7 的重启动作是在 UI 线程同步执行的，所以整个界面被拖死，看起来就是
   「点了没反应」。真机探针 `hw_probe_reboot_system` 稳定复现「运行超过 60 秒」。
2. 🟠 设备停在 9008/EDL 时，adb 和 fastboot 天然都看不到设备，两条工具链都失败。

修复：

- 新增 `run_tool_bounded()`：自己 `Command::spawn` + `try_wait` 轮询，12 秒硬超时后
  `kill()` 子进程，不再泄漏 adb/fastboot 进程，也不再阻塞 UI。
- `on_run` 里对 `m:reboot-*` 动作改后台线程执行，完成后回写状态/输出/进度。
- adb 与 fastboot 都失败时，枚举串口并对非 COM1 的口逐个尝试 `edl reset`（Firehose 复位）。
  `available_ports()` 已把 9008 排在最前，所以优先命中真机口。

**真机复验（设备停在 COM3 / QDLoader 9008，ADB/Fastboot 均无设备）**：

```
adb reboot SYSTEM -> 退出码 1（无设备）
fastboot -> 12s 超时，进程被终止
EDL 复位（COM3）-> CLI 执行完成，设备收到 firehose power=reset ACK
```

设备随后重新枚举为 ADB（`a324840b / Lenovo TB-J607F`），`sys.boot_completed=1`。
`cargo test --workspace` 444 项全绿；修复已打包为 `20261129-r2`。
