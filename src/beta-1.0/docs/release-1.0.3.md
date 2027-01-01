# KunClient 1.0.3 发布说明

发布日期：2026-12-26

## 修复与改进

- **MTK / 天玑 1200（MT6893）**
  - DA 文件按官方定长槽位解析，能找到非首槽的 `0x6893` 条目；`MTK_DA_v6` 自动走 XML DA 路径。
  - 补全 XML DA 下的读分区表、读回、写入、擦除（写零）和重启释放。
  - Preloader 端口先发 `0xA0` 唤醒字节再握手。
  - 补全 MTK / OEM 变体 VID-PID 与无 COM 口时的 LibUsb 通道（含 DA 重新枚举）。
  - MTK 模式支持选择目录并递归识别 scatter / DA / preloader / auth；不再把任意 `.txt` 当分区表、把任意 `.bin` 当 DA。
- **免费版登录闸门**
  - 已登录用户直接放行设备功能，不再被旧的本地订阅到期缓存拦截。
- **高通 EDL / Sahara**
  - `msm_id 0x2280E1` 识别为 `SM8650 (Snapdragon 8 Gen 3)`。
  - 补全 Sahara 状态 `0x24–0x28`，对 `0x29` 给出「新版 BootROM 拒绝了引导文件」的说明与处理建议。
  - 引导被拒时错误信息带上设备芯片、当前引导文件名和下一步建议。
  - 发送前检测引导文件内嵌的芯片标记，与已识别设备不匹配时提前提示。
  - 多镜像目录里只选中单个 `prog_firehose_ddr.elf` 时，自动改用同目录的 `qsahara_device_programmer.xml`。
- **版本**
  - 工作区版本、Cargo.lock、服务端默认版本号更新为 `1.0.3`。

## 产物

- `dist-single/KunClient-1.0.3.exe`（21,584,919 字节）
- SHA-256：`81eabee9bf068659ba1cd1beebe890a3e60100cf45996e6cb3ee2f916240d36e`
- 已生成并验证签名清单：`KunClient-1.0.3.exe.sig.json`、`update-manifest.json`、`update-manifest-beta.json`

## 验证

- `kun-edl`：单元测试与协议测试通过（含 SM8650 识别、0x29 报错、Programmer 芯片标记）。
- `kun-ui`：单元测试与全部集成测试通过。
- `kun-app` / `kun-cli --lib`：测试通过。
- 单文件版：`--version` 输出 `1.0.3`；隔离状态目录下 GUI 启动 10 秒未崩；随包工具正常展开。
