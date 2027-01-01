# KunClient 1.0.9 发布说明

发布日期：2026-12-27

> 状态更新（2026-12-27）：已由 Beta 通道**正式提升为正式版**（Stable 通道），正式版 1.0.5 及更早用户会收到本版本更新；转正记录见 `docs/releases/1.0.9.md`。

## 更新内容

### 一键 ROOT 多适配 3 个面具（共 6 种）
- 在一键 ROOT 小窗里，除了原有 `Magisk v31.1` / `KernelSU v3.3.2 LKM` / `APatch 11307`，新增：
  - **Magisk Alpha 31100**（`vvb2060/Magisk` 最新 release `31100`）：与 Magisk 同门，流程完全一致，改用官方 Alpha APK 中提取的 `magiskinit` / `magisk` / `init-ld`（arm64-v8a / armeabi-v7a / x86_64），支持 boot / init_boot；包名 `io.github.vvb2060.magisk`。
  - **KernelSU Next v3.4.2 LKM**（`KernelSU-Next/KernelSU-Next`）：按设备内核 KMI 选用官方 `aarch64_{kmi}_kernelsu.ko`（8 个 KMI：android12-5.10 ~ android17-6.18）与官方 `ksuinit`，通过 `ksud boot-patch --module … --init … --arch aarch64 --kmi …` 脱机注入 ramdisk；包名 `com.rifsxd.ksunext`。目前仅支持 arm64-v8a 设备，非 arm64 会前置报错并建议换面具。
  - **SukiSU Nova v3.0.0**（`SukiSU-Nova/SukiSU-Nova`）：同样按 KMI 注入 SukiSU 官方 `ksuinit-aarch64`（644,672 B）与 8 个 `lkm-aarch64-{kmi}_kernelsu.ko`；包名 `com.sukisu.nova`。同样仅支持 arm64-v8a。
- 小窗保持一窗完成、简单小巧：468×488（原 468×452，小屏仍自动缩到 `parent - 24`）。面具 chip 排成两行：
  - 第一行：`Magisk` / `Magisk Alpha` / `APatch`
  - 第二行：`KernelSU` / `KernelSU Next` / `SukiSU`
  - 切换面具时下方一句话说明随之更新（版本、修补方式、arm64 / KMI 要求等）。
- 完整流程不变：选面具 → 选原厂 boot / init_boot 镜像（或 OTA zip / payload.bin）→ 脱机修补 → 校验 → 重启进 Fastboot，失败自动切 FastbootD 再试 → 刷入 → 重启等开机 → 下载并 SHA-256 校验官方面具 APK → 安装并打开。
- 目标分区：APatch 仍刷 `boot`；Magisk / Magisk Alpha / KernelSU / KernelSU Next / SukiSU 有 `init_boot` 刷 `init_boot`，否则刷 `boot`。
- 校验加强：Magisk / Magisk Alpha 用 `magiskboot cpio test == 1` 校验修补标记；KernelSU / Next / SukiSU 检查 ramdisk 含 `kernelsu.ko` 与 `init.real`，且 Next / SukiSU 额外从 ramdisk 取出 `init` 与随包官方 `ksuinit` 逐字节比对一致（避免版本错配）。
- KernelSU 系（含 Next / SukiSU）与之前一样需要手机能正常开机并连 ADB 读取内核版本推 KMI；Fastboot-only 时会如实提示改用 Magisk / Magisk Alpha / APatch。
- 失败处理不变：任何一步失败都写明卡在哪一步与原因，并保留已生成的修补镜像路径，不谎称成功。

### 随包资源（rootkit）
- `rootkit/magisk-alpha/{arm64-v8a,armeabi-v7a,x86_64}/{magiskinit,magisk,init-ld}`：来自 Magisk Alpha 31100 官方 `app-release.apk`。
- `rootkit/kernelsu-next/arm64-v8a/{ksuinit, …8 个 KMI 的 _kernelsu.ko}`：来自 KernelSU Next v3.4.2 官方发布（与官方 release 资产大小、内容逐一核对）。
- `rootkit/sukisu/arm64-v8a/{ksuinit, …8 个 KMI 的 _kernelsu.ko}`：来自 SukiSU Nova v3.0.0 官方发布（`ksuinit-aarch64` 及 APK 内嵌 libksud 提取的 LKM，与官方 release 资产逐一核对）。
- `rootkit/NOTICE.md` 补齐 3 个新面具的来源 / 版本 / 许可；`pack-single.py` 必检文件与 `build-single-beta.ps1` 冒烟校验均加入新目录；`RootTools::locate()` 也要求新目录的 `magiskinit` / `ksuinit` 存在。
- 单文件 exe 因内嵌 rootkit 从 33,255,737 B（31.72 MB）增至 36,946,171 B（35.23 MB）。

### 新增面具 APK 托管（已上传并校验 200 / MIME / SHA-256）
| 文件（`https://kunawa.cn/assets/root/…`） | 大小 | SHA-256 | 包名 |
| --- | --- | --- | --- |
| `Magisk-Alpha-31100.apk` | 10,683,186 B | `fb613e30f4889d03a88c7352a23a520f94753ed75c3e2b36498e074424691a24` | `io.github.vvb2060.magisk` |
| `KernelSU_Next_v3.4.2_33355-release.apk` | 16,682,167 B | `774a5511f7034a4930e881114e202319cbdc34c5aaaa5c7c6b6d2902364e4c58` | `com.rifsxd.ksunext` |
| `SukiSU_Nova_v3.0.0_35000-arm64-v8a-release.apk` | 12,016,450 B | `1202adb835a64d8b3df703da7884a2966f8728c131cffb29fb5f48d31d81ac85` | `com.sukisu.nova` |

## 产物
- `dist-single/KunClient-1.0.9.exe`（36,946,171 字节，35.23 MB）
- SHA-256：`f2d040bedcb2b5cb65589a5355abd09f4219877f5498b151d88cf6f659eedd79`
- 已生成并上传签名清单：`KunClient-1.0.9.exe.sig.json`、`update-manifest-beta.json`、`update-manifest.json`
- 线上已发布：`https://kunawa.cn/api/v2/app/version?channel=beta` 返回 `1.0.9`，`downloadUrl=/assets/KunClient-1.0.9.exe`，`updateManifestUrl=/assets/update-manifest-beta.json?v=1.0.9`；数据库备份 `database.sqlite.bak-2026-12-27-pre-1.0.9`。Beta 发布时 Stable / Legacy 仍为 1.0.5；同日稍后已正式转正：Stable / Beta / Legacy 均为 1.0.9（备份 `database.sqlite.bak-2026-12-27-pre-1.0.9-stable`）。

## 验证
- `cargo test -p kun-ui --offline`：138 项单元测试（3 ignored）+ 全部契约测试通过。其中 `root_engine::tests` 14 项：原 10 项 + 新增 `all_root_managers_metadata_complete`（6 个面具元数据 / 别名 / 家族归类 / 包名唯一）、`magisk_alpha_patch_synthetic_init_boot_works`、`kernelsu_next_patch_synthetic_init_boot_works`（含非 arm64 拒绝与未知 KMI 拒绝）、`sukisu_patch_synthetic_init_boot_works`，全部使用合成 init_boot 真实调用工具修补并再次解包校验。
- `tests/root_dialog_contract.rs` 扩展为 6 个面具（label / id / 选中态 / SelectChip 数量 = 6），3 项全部通过。
- `build-single-beta.ps1` 单文件构建与脱环境冒烟通过：`--version` 输出 1.0.9，CLI/busybox 模式 ✓，GUI 启动 10 秒未崩，随包工具展开 62 个文件（原 35 + 新增 rootkit 27 个文件，含 Magisk Alpha / KernelSU Next / SukiSU 关键文件校验）。
- 三个新 APK 已上传到 `assets/root/`：HEAD 200、MIME `application/vnd.android.package-archive`、content-length 与本地一致、线上 SHA-256 与官方一致。
- 线上 Beta 清单校验：sha256 一致 + 公钥验签 OK；`.sig.json` 一致，version=1.0.9；直链 HEAD 200，content-length 36,946,171。