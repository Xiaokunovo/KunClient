# EDL 通信修复（2.3.3 补丁，2026-11-08）

针对反馈「EDL 通信有问题」（连接设备、Sahara/Firehose 握手、读分区表/刷写中断、刷后校验报通信错误），
按代码审计 + 协议回归测试做的一轮加固。**未改协议指令序列**，全部是容错、超时、状态判定和诊断增强。

## 一、连接阶段

| 修复 | 文件 | 说明 |
|---|---|---|
| 端口打开重试 | `app/EdlWorker.cpp` | 驱动刚枚举时一次瞬时打开失败不再直接判失败；150ms 后重试一次 |
| 部分 Sahara 帧判定 | `app/EdlWorker.cpp` | `peekExactly(8,400ms)` 只到部分字节时，**必须前缀命令字为 0x01/0x04 才按 Sahara 处理**；任意残留字节不再误判（避免向活着的 Firehose 会话写 Sahara 唤醒包） |
| Firehose 直连探测 2s | `app/EdlWorker.cpp` | 1.2s → 2s，覆盖 programmer 慢启动/后置 Hub；判负日志说明「可能是启动慢」 |
| 端口下拉可手输 | `ui/pages/EdlFlashPage.cpp/.h` | 可编辑 + `selectedPort()`：枚举漏掉 qcusbser 端口时可直接输 `COMx`；重扫不再顶掉手输值，也不会「连到列表第一项」 |
| 忙/连接期不重扫端口 | 同上 | `m_busy || m_connectingIntent` 时跳过端口枚举 |
| 元类型注册 | `main.cpp` | 恢复 HEAD 里被精简掉的 `qRegisterMetaType`（EDL 各类型），避免 queued 调用/字符串 invoke 的运行时问题 |
| 连接失败排查提示 | `ui/pages/EdlFlashPage.cpp` | 按「Programmer / 打开端口 / Sahara·Firehose」三类给出可操作提示 |

## 二、Sahara / Firehose 握手

| 修复 | 文件 | 说明 |
|---|---|---|
| READ_DATA 请求流保护 | `protocol/Sahara.cpp/.h` | 新增 `SaharaTransferGuard`：同 offset 重传容忍 3 次、倒退（落回已传区间）容忍 3 次，超过判死；按「已传输高水位」判定前进，正常连续块永不误杀 |
| 总超时自适应 | `protocol/Sahara.cpp` | 原固定 120s → 120s + 每 MiB 2s，封顶 600s；大 Programmer 不再被硬超时误杀 |
| 多镜像同款保护 | `protocol/Sahara.cpp` | 换 image_id 时重置保护器；总超时按全部镜像大小计算 |
| Firehose 日志帧累计上限 | `protocol/Firehose.cpp` | 8MiB XML / 4M 字符 messages 封顶（H-8），「只吐日志不回 ACK」的设备不再吃满内存/无限打转；正常 OPPO 日志量级余量 20~100 倍 |

## 三、擦除 / 刷写 / 刷后回读

| 修复 | 文件 | 说明 |
|---|---|---|
| erase 哨兵等待恢复可靠默认 | `protocol/Firehose.cpp`、`kc/config/AppSettings.*` | 默认 350ms（旧行为），可配 80~500ms；不再用 80ms 下限导致慢 UFS 误报「假擦除」 |
| 刷后回读不再污染成功消息 | `app/EdlWorker.cpp` | 回读失败/通信异常只写独立日志，`finish` 成功消息只表达刷写结果；通信类错误立即中止回读，不再刷屏 |
| **刷后校验升级为内容比对** | `app/EdlWorker.cpp/.h` | 刷写时记录「设备扇区 ← 源镜像偏移」映射（`WrittenSegment`），刷后按映射抽样回读并**逐字节比对源镜像**（首/中/尾 + 均匀采样点，sample 256 点 / full 2048 点，单点 ≤128 扇区）。不一致时给出首个差异字节位置；无映射时才退化为「仅验证可读性」并明确标注 |
| M-13 容量交叉校验真正生效 | `app/EdlWorker.cpp` | 读 GPT 时对每个 LUN 现场 `getstorageinfo` 与 `backupLba+1` 比对，取小并告警（旧代码查已清空的缓存，永远不触发） |
| XML 刷写不再重复页面侧校验 | `ui/pages/EdlFlashPage.cpp` | worker 已内部回读，页面不再触发第二次 |
| **设置页接线** | `ui/pages/SettingsPage.cpp/.h` | 新增「刷后校验」（关/抽样/全量）与「擦除等待」（80~500ms）两项，带说明与 tooltip，读写 `edlPostFlashVerify` / `edlEraseSentinelWaitMs`，保存时按 80~500 钳制 |

## 四、停止 / VIP / 诊断

| 修复 | 文件 | 说明 |
|---|---|---|
| 停止立即生效 | `ui/pages/EdlFlashPage.cpp` | 停止按钮与析构的 `requestStop` 改 `DirectConnection`：worker 卡长读时也能立即置取消位 |
| VIP 包识别修复 | `ui/pages/EdlFlashPage.cpp` | 恢复 `OplusVipSession::discoverPackage`（旧新页实现随便挑两个文件当 digest/sign，设备端 Verify 必失败），并自动回填 programmer |
| EDL 日志导出 | `ui/pages/EdlFlashPage.cpp/.h` | 新增「导出日志」按钮，一键保存端口/编程器/存储 + 完整日志文本；日志本身已由 `LogView` 落盘到 `%LOCALAPPDATA%\KunClientState\logs\session-*.log` |
| 去掉无效跨线程写 | `app/EdlWorker.cpp`、`ui/pages/EdlFlashPage.cpp` | `edlLastConnectMode` 无读取方，删除 worker 线程写 AppSettings 与每次连接成功后的整包落盘 |

## 五、验证

- `kc-edlproto-tests`：新增 `testSaharaTransferGuard`（连续流/重传/倒退/超时）、`testFirehoseFrameAccumulationCap`、`testSegmentProbePlan`（段尾必须被采到、采样点不越界、非法入参返回空），全部通过。
- `kc-edl-flash-ui-tests`：新增「导出日志按钮存在」「端口下拉可编辑」「手输 COM9 经重扫仍保留」「设置页刷后校验/擦除等待的回显与落盘（含 80~500 钳制）」，全部通过。
- `ctest`：**39/39 全部通过**。
- `--cli connect COM1` 冒烟：打开端口 → Firehose nop → 回退 Sahara → 明确报错 → 退出码 0，无崩溃、无 `Cannot queue arguments`。
- `--page EdlFlash` / `--page Settings` GUI 冒烟：正常渲染、stderr 为空；strip 后的单文件 exe 同样正常。

## 六、仍然需要注意

1. 本机没有 9008 真机，以上为代码审计 + 假设备协议测试 + 本机串口冒烟；真机上若仍失败，请点 EDL 页「导出日志」把文件发来，或从 `%LOCALAPPDATA%\KunClientState\logs\session-YYYYMMDD.log` 取最后 30 行。
2. 刷后内容比对是**抽样**：抽样点一致能说明「写进去的是对的」，但不能证明整盘每个字节都对；要全量校验请把设置里的「刷后校验」改成全量（仍是采样 2048 点，不是逐字节全盘）。
3. `super` 走 META 免合并写入时，段映射记录的是展开后的物理区间与源镜像偏移；FILL 图案段（全零/全 FF 填充）没有源文件可比对，比对时自动跳过并计入「段数」分母。