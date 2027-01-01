# Rust 重写 — 真机（EDL）验证指南

> 📌 **真机回归状态（2026-11-28）**：EDL 链路已在 TB-J607F 上完成只读 + 破坏性全矩阵回归，
> 结果、证据与发现的缺陷见 [`real-hardware-regression-20261128.md`](real-hardware-regression-20261128.md)。
> 本指南仍作为操作手册保留；MTK / VIP 真机验证仍未做。
>
> ⚠️ **安全声明**：刷机有风险。任何刷写操作之前必须先 `--dry-run` 确认计划，且有可恢复的备份（原厂刷机包 + 本机备份）。
> 刷机有风险：操作失误可能导致设备变砖 / 数据丢失 / 保修失效，自行承担全部后果。
> 仅限本人合法拥有、或已获得明确授权的设备。

## 0. 前置

- Windows x86_64，设备进入 EDL 9008 模式（Qualcomm HS-USB QDLoader 9008 出现在设备管理器）
- Programmer（`.melf`，对应机型签名），刷机包目录含 `rawprogram*.xml` + 镜像文件
- 构建：`cargo build --release -p kun-cli`
- 状态检查：`kunclient-cli --version`

## 1. 连接探测（不写入任何字节）

```powershell
# 仅验证端口 + Sahara 握手 + Programmer 签名链
kunclient-cli edl info --port COM4 --programmer path\to\prog_firehose.melf
# 输出
# {"type":"device","data":{"serial":"...","hwid":"...","msmId":"...","model":"SM8550","storage":"UFS", ...}}
```

读不到 `device` 事件、返回 `error.kind=sahara`：检查 Programmer 签名与机型匹配、DTR 是否被识别（COM 口）、线材/端口供电。

## 2. 只读验证（读 GPT，零写入）

```powershell
kunclient-cli edl read-gpt --port COM4 --programmer path\to\prog_firehose.melf --lun 0 --output gpt0.bin
# 输出 gpt 事件，列出全部 GPT 分区（name/firstLba/lastLba），gpt0.bin 为原始 34 扇区

# 一并对照 C++/Qualcomm 官方工具解析出的分区表
```

## 3. 刷机包预检（dry-run，零写入）

```powershell
kunclient-cli edl flash --port COM4 --programmer path\to\prog_firehose.melf --package path\to\package --dry-run
# 输出：发现 rawprogram 数量 → 每个 entry 的 plan 事件（filename/lun/sectors/sparse…）
#       → result{dryRun:true, warnings:[...]}
```

**dry-run 必须人工确认**：分区清单、扇区数、镜像存在性、超大条目。确认无误再进入第 4 步。

## 4. 真机刷写（破坏性）

```powershell
# 先 vendor 一个分区试水（可选）：
kunclient-cli edl flash --port COM4 --programmer path\to\prog_firehose.melf --package path\to\package --yes
# 或对整机：
kunclient-cli edl flash --port COM4 --programmer path\to\prog_firehose.melf --package path\to\package --yes --erase
```

- 刷写链路：Sahara 上传 Programmer → `configure`（8 MiB 申请 + 降档）→ 逐 LUN 容量探测（`NUM_DISK_SECTORS` 解析）→ 逐分区 RAW 写入（分片 = 协商 payload，通常 8 MiB）
- `--erase`：另执行 rawprogram 里的 erase-only 条目（含多点哨兵回读；假擦除会报错中止）
- 进度/日志事件均为 NDJSON（`progress` / `log` / `error` / `result`）
- 中途 Ctrl-C 在传输边界生效（协议循环每个块边界都会检查取消标记）

## 5. 刷写后

```powershell
kunclient-cli edl reboot --port COM4 --programmer path\to\prog_firehose.melf
# 设备常在接受 power 命令后立即拆 USB，ACK 到不了主机 → acknowledged=false 按已提交处理
```

## 已知限制（Rust 版首轮）

- 稀疏镜像（sparse）不在 CLI 展开：需要 `--dry-run` 时看 `sparse: true` —— 暂不支持，用 Qt 版或 rawprogram 直写 unzip 后的镜像
- OPPO VIP 初始化（Digest/Verify/Sign/SHA256）**代码已移植**，但真机行为未验证；CLI 未暴露（走 Rust 库 `initialize_oplus_vip`）
- MTK：`kun-mtk` 协议栈已按 penumbra 1.1.0 的流程重写，`kunclient-cli mtk`（scan/da/info/partitions/read/erase/reboot/flash）与 UI 均已接线，见 [`rust-mtk-rewrite.md`](rust-mtk-rewrite.md)；**真机验证仍未做**
- 全擦除（eraseLun 整段）不支持；分区级擦除走 `program` 里 unmatched 的 erase-only 条目
