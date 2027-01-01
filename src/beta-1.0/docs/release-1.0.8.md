# KunClient 1.0.8 发布说明

发布日期：2026-12-27

## 更新内容

### 一键 ROOT 重做为真实完整流程（脱机修补 → Fastboot / FastbootD 刷入 → 开机装面具）
- 入口不变：快捷操作 → `ROOT / ADB` → `一键 ROOT`，弹出主窗内的小窗（不再换页）。
- **小窗依旧简单小巧**（468×452，小屏自动缩到 `parent - 24`）：
  - 顶部三个面具 chip：`Magisk` / `KernelSU` / `APatch`，下方一句话说明当前面具的特点与要求；
  - 「选择镜像…」+ 已选镜像摘要（文件名 · 大小 · 镜像类型 / 打包类型）；支持直接选原厂 `boot.img` / `init_boot.img`，也支持含镜像或 `payload.bin` 的 OTA zip / `payload.bin`（按设备目标分区自动解出）；
  - 一个主按钮「一键 ROOT」+ 结果区：执行中 `root-busy` 禁用选择与主按钮，顶部状态随阶段实时更新，结束后列出逐步结果与结论；
  - 失败不谎称成功：写明卡在哪一步、原因，并保留已生成的修补镜像路径；APatch 会生成并提示超级密钥（同时另存为 `.img.superkey.txt`）。
- **后端流程**（`crates/kun-ui/src/root_engine.rs` + `oneclick_root.rs`）：
  1. 检测设备：ADB 优先（机型 / Android 版本 / ABI / `uname -r` 内核版本 / 槽位 / Bootloader 解锁状态 / 是否有 `init_boot` 分区），其次 Fastboot（`getvar`）；未解锁、未授权、离线等状态如实报错。
  2. 目标分区：APatch 永远刷 `boot`（改内核）；Magisk / KernelSU 有 `init_boot` 刷 `init_boot`，否则刷 `boot`；并检查所选镜像类型是否匹配目标分区（防止选错 `boot.img` / `init_boot.img`）。
  3. 脱机修补（全部调用官方工具，随包 `rootkit/` 提供，来源与许可见 `rootkit/NOTICE.md`）：
     - **Magisk v31.1**：`magiskboot.exe` + 官方 APK 内提取的 arm64-v8a / armeabi-v7a / x86_64 `magiskinit` / `magisk` / `init-ld`，复刻官方 `boot_patch.sh`（unpack → cpio test → compress=xz → config → cpio add/patch/backup/mkdir .backup → dtb test/patch → 三星 RKP/defex/PROCA 内核 hexpatch → repack）。
     - **KernelSU v3.3.2 LKM**：官方 `ksud.exe boot-patch --kmi <kmi>`（内置各 KMI 的 LKM），KMI 由 `uname -r` 的 `-androidNN-` 标签 / Android 大版本 + 内核主次版本推断；因此 KernelSU 要求手机能开机连 ADB 读取内核版本。
     - **APatch 11307（KernelPatch 0.14.0）**：官方 `kptools.exe` + `kpimg`：`unpack` → 检查内核 `CONFIG_KALLSYMS=y` → `-p -S <超级密钥> -k kpimg` 注入内核 → `repack`。
  4. 修补校验：产物仍为合法 `ANDROID!` 镜像；Magisk 用 `magiskboot cpio test` 确认为已修补标记（返回 1）；KernelSU 解包确认 ramdisk 含 `kernelsu.ko` 与 `init.real`。
  5. 刷入：ADB 下 `adb reboot bootloader` 进入 Fastboot → `fastboot flash <boot|init_boot>`；失败自动 `fastboot reboot fastboot` 切 FastbootD（检查 `is-userspace=yes`）再试一次；两种模式都失败才报错，并尝试重启回系统、保留修补镜像。
  6. 开机：`fastboot reboot` → 等 ADB 上线（最长 180 秒，未授权会明确提示）→ 等 `sys.boot_completed=1`（最长 180 秒）。
  7. 装面具：下载官方原版 APK 到本地缓存（站点 `https://kunawa.cn/assets/root/` 优先，失败走 GitHub 镜像兜底），SHA-256 与官方发布逐字节校验一致后 `adb install -r`，再用 `pm path` 确认包已安装，最后用 `monkey` 打开面具（部分 ROM 限制后台启动时提示手动打开）。
- **面具 APK 托管**（已上传并 HEAD 校验 200 / MIME `application/vnd.android.package-archive`，大小一致）：
  - `Magisk-v31.1.apk`（10,679,283 B）
  - `KernelSU_v3.3.2_32767-release.apk`（14,877,611 B）
  - `APatch_11307_6ccd02f_HEAD-release-signed.apk`（7,415,690 B）
- 随包资源：`rootkit/`（`magiskboot.exe`、`ksud.exe`、`kptools.exe` + `msys-2.0.dll` + `msys-z.dll`、`kpimg`、`magisk/<abi>/{magiskinit,magisk,init-ld}`）纳入 `pack-single.py` 资源 ZIP 与冒烟校验；单文件 exe 因内嵌 rootkit 从 20.71 MB 增至 31.72 MB。

### 包含 1.0.7 的全部更新
- 手机投屏小窗标题栏左上角显示 KunClient K 图标；
- 窗口居中 / 高 DPI / 多屏修复等（详见 `docs/release-1.0.7.md`）。

## 产物
- `dist-single/KunClient-1.0.8.exe`（33,255,737 字节，31.72 MB）
- SHA-256：`7444f8f95abe9a178cf24f2e817079698dc95a9ca2ff746476f7515a7ac54d0c`
- 已生成并上传签名清单：`KunClient-1.0.8.exe.sig.json`、`update-manifest-beta.json`、`update-manifest.json`
- 线上已发布：`https://kunawa.cn/api/v2/app/version?channel=beta` 返回 `1.0.8`，`downloadUrl=/assets/KunClient-1.0.8.exe`，`updateManifestUrl=/assets/update-manifest-beta.json?v=1.0.8`；数据库备份 `database.sqlite.bak-2026-12-26-pre-1.0.8`。Stable / Legacy 仍为 1.0.5，未改动。

## 验证
- `cargo check -p kun-ui --offline` 通过（Slint 界面编译 + Rust 编译）。
- `cargo test -p kun-ui --offline --bin kun-ui root_engine::tests`：10 项全部通过（合成 init_boot v4 头解析、KMI 推断、目标分区规则、超级密钥格式、zip 内目标镜像提取与不匹配报错、Magisk 合成镜像真实修补 + 再次解包校验、KernelSU 合成镜像真实修补 + 校验、未知 KMI 报错、APatch 对无 CONFIG_KALLSYMS 合成的 boot v2 如实报错）。
- `cargo test -p kun-ui --offline`：134 项单元测试 + 全部契约测试通过（`tests/root_dialog_contract.rs` 按新版小窗重写 3 项：入口/覆盖层、面具与镜像选择 + 单选主按钮约束、后台执行与回写/root-busy 约束、流程步骤与三种面具动作）。
- `build-single-beta.ps1` 单文件构建与脱环境冒烟通过：`--version` 输出 1.0.8，CLI/busybox 模式 ✓，GUI 启动 10 秒未崩，随包工具展开 35 个文件（含 rootkit 三工具）。
- 线上 Beta 清单校验：sha256 一致 + 公钥验签 OK；`.sig.json` 一致，version=1.0.8；直链 HEAD 200，content-length 33,255,737。