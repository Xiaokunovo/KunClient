# KunClient 1.0.10 发布说明

发布日期：2026-12-27

> 状态更新（2026-12-27）：已由 Beta 通道**正式提升为正式版**（Stable 通道），Stable / Beta / Legacy / 官网均为 1.0.10；转正备份 `database.sqlite.bak-2026-12-27-pre-1.0.10-stable`，转正前 Stable 为 1.0.9。

## 更新内容

### SukiSU 面具升级为 Nova v3.0.1
- 一键 ROOT 的 **SukiSU** 选项由 Nova v3.0.0 升级为官方最新 **v3.0.1**（官方发布已迁至自建 Forgejo `git.nya.shirkneko.top:20003/shirkneko/SukiSU`，GitHub 仓库仅有 v3.0.0）。
- 官方面具 APK：`SukiSU_Nova_v3.0.1_35203-release.apk`（24,878,346 B，`versionCode=35203`，`versionName=v3.0.1`，包名 `com.sukisu.nova`，SHA-256 `e2ef30dff7be55b8e08dcf6c4be02dd6d1596450522d2b2fca357101d0ac1a7f`）。
- 客户端下载地址：主地址 `https://kunawa.cn/assets/root/SukiSU_Nova_v3.0.1_35203-release.apk`；回退地址改为官方发布直链 `https://git.nya.shirkneko.top:20003/shirkneko/SukiSU/releases/download/v3.0.1/SukiSU_Nova_v3.0.1_35203-release.apk`。
- UI 文案同步更新为「SukiSU Nova v3.0.1：按内核 KMI 注入官方内核模块（仅 arm64），需能读取内核版本。」

### 随包资源（rootkit/sukisu，全部来自 v3.0.1 官方发布）
- `ksuinit`（源 `ksuinit-aarch64`）：630,608 B，SHA-256 `a14cd615a93127cb82f8d7f94cd0006b90729fd01a8613f4a60e18d0194ef153`。
- 原有 7 个基础 KMI 模块同步更新到 v3.0.1：`android12-5.10` / `android13-5.10` / `android13-5.15` / `android14-5.15` / `android14-6.1` / `android15-6.6` / `android16-6.12`；android17 拆分为 **`android17-6.18-kg5_kernelsu.ko`**（641,504 B）与 **`android17-6.18-kg6_kernelsu.ko`**（641,256 B），LKM 共 9 个。
- 官方 v3.0.1 将 `android17-6.18` 的 LKM 按 KMI 代际构建（kg5 对应 6.18.32 系内核，kg6 对应 6.18.65 系内核）；原单一 `android17-6.18_kernelsu.ko` 已移除。
- `rootkit/sukisu/arm64-v8a/` 共 10 个文件，6,853,544 B；与官方 release 资产逐一核对大小与 SHA-256 一致。
- `rootkit/NOTICE.md`、`pack-single.py` 必检文件、`build-single-beta.ps1` 冒烟校验同步更新（必检 kg5 / kg6）。

### android17-6.18 KMI 代际自动选择
- `kmi_from_kernel` 复用官方 ksud 的 `format_kmi` 规则（`KMI_GENERATIONS = [("android17-6.18", [5, 6])]`）：
  - 内核版本串带 `android17-5`（如 `6.18.32-android17-5-g…`）→ `android17-6.18-kg5`；
  - 带 `android17-6` 或更高代际（如 `6.18.65-android17-6-g…`）→ `android17-6.18-kg6`；
  - 不带代际 → 取最新 `kg6`；代际小于 5 → 取最早 `kg5`；
  - 其他 KMI 不受影响（不追加 `-kg`）。
- 模块查找按 `{kmi}_kernelsu.ko` 自然命中 `kg5` / `kg6` 两个官方文件，仍通过共用 `ksud.exe boot-patch --kmi … --module … --init … --arch aarch64` 注入，并校验 ramdisk 内 `kernelsu.ko`、`init.real` 及 `init` 与随包官方 ksuinit 逐字节一致。
- 错误提示补充支持范围「android17-6.18 kg5·kg6」。

## 产物
- `dist-single/KunClient-1.0.10.exe`（37,150,094 字节，35.43 MB；资源 ZIP 27,567,990 B）
- SHA-256：`42c14123b9186d3e99673c82a6a2ebe9c9df27b89dc1f531e42eb7bf19ce4cad`
- 已生成并上传签名清单：`KunClient-1.0.10.exe.sig.json`、`update-manifest-beta.json`、`update-manifest.json`
- 线上已发布：`https://kunawa.cn/api/v2/app/version?channel=beta` 返回 `1.0.10`（`channel=beta`、`forceUpdate=false`、`sizeText=35.4 MB`、`downloadUrl=/assets/KunClient-1.0.10.exe`、`updateManifestUrl=/assets/update-manifest-beta.json?v=1.0.10`）；Stable 与 Legacy 仍为 1.0.9 未动。
- 数据库备份：`database.sqlite.bak-2026-12-27-pre-1.0.10`；旧 Beta 清单备份：`assets/update-manifest-beta.json.bak-pre-1.0.10`。

## 验证
- `cargo test -p kun-ui --offline`：138 项单元测试（3 ignored）+ 全部 21 个测试套件通过，0 失败。`root_engine::tests` 14 项：`kmi_prefers_kernel_android_tag` 新增 android17 kg5 / kg6 / 无代际 / 低代际 / 高代际 / 无标签回退等断言；`sukisu_patch_synthetic_init_boot_works` 用合成 init_boot 真实调用 v3.0.1 的 `android16-6.12`、`android17-6.18-kg5`、`android17-6.18-kg6` 三份官方模块修补并再次解包校验全部通过，旧式无代际 `android17-6.18` 会如实报缺 KMI。
- `tests/root_dialog_contract.rs` 3 项通过（6 个面具契约、小窗结构、后台执行链路）。
- `build-single-beta.ps1` 单文件构建与脱环境冒烟通过：`--version` 输出 1.0.10，CLI/busybox 模式 ✓，GUI 启动 10 秒未崩，随包工具展开 63 个文件（较 1.0.9 的 62 个 +1，包含 SukiSU kg5 / kg6 模块校验）。
- SukiSU v3.0.1 APK 已上传到 `assets/root/`：HEAD 200、MIME `application/vnd.android.package-archive`、content-length 24,878,346 与本地一致、线上 SHA-256 与官方一致。
- 线上 Beta 清单校验：sha256 一致 + 公钥验签 OK；`.sig.json` 一致，`version=1.0.10`；直链 HEAD 200，content-length 37,150,094。