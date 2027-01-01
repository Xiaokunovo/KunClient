# 更新日志

KunClient 桌面端（C++/Qt6）的用户可见变更记录。
版本号以 `src/cpp/kc/version.h` 为准，改动会同步到 CMakeLists、服务端版本闸门与 UA 头。

---

## 1.0.20：更新弹窗下载中界面重做（2027-01-01）

> 发版说明见 [`docs/releases/1.0.20.md`](docs/releases/1.0.20.md)，更新弹窗文案 [`docs/releases/1.0.20.update.txt`](docs/releases/1.0.20.update.txt)。

- 修复更新弹窗开始下载后「很空白很奇怪」：旧 `UpdateDialog.slint` 把 busy 进度块做成嵌在外层 `VerticalLayout` 里的嵌套 `VerticalLayout`，抢走竖直拉伸空间 → 更新说明区从 ~210px 缩到 ~90px、中间空出一大片，标题还停在「发现新版本」，底部是孤零零的禁用「正在更新…」按钮。
- 现在：标题/副标题切成「正在更新 / 正在更新到 vX」；进度块改为固定高度 84px 的独立 `Rectangle` 卡片（阶段文字 + 18px 大号百分比 + 8px 圆角进度条 + 安装提示），外层只有说明区一个 `vertical-stretch: 1`；轨道换 `Theme.track`（浅色/深色均可见）、填充 `Theme.accent` 带 160ms 过渡动画；底部改为「正在更新，请勿关闭程序」状态提示（强制更新时为「强制更新中，请勿关闭程序」）。
- `SettingsDialog.slint` 的设置窗更新进度条同步统一配色与字号（轨道 `Theme.track`、8px 圆角、12px 阶段文字、14px 百分比）。
- debug 预览钩子 `KUN_UI_UPDATE_PROGRESS` 保留 `KUN_UI_UPDATE_FORCE=1` 组合（便于截图验收强制更新 + 下载中）；新增契约测试 `busy_download_state_uses_fixed_progress_card`（`tests/update_dialog_scroll_contract.rs`）。
- 版本号 1.0.19 → 1.0.20。

---

## 1.0.19：工具小窗化（Payload 提取 / Super 合并 / 镜像与 ROM 工具 / ROM 工具箱）+ 字库牌子 + 顶部菜单整理 + 合规加固（2027-01-01）

> 1.0.x 正常版本线（Rust 客户端 `src/beta-1.0`）。发版说明见 [`docs/releases/1.0.19.md`](docs/releases/1.0.19.md)，更新弹窗文案 [`docs/releases/1.0.19.update.txt`](docs/releases/1.0.19.update.txt)。

### 新增 / 改造：独立小窗（与「一键 ROOT」同款顶层窗口）

- **Payload 提取**（`PayloadDialog.slint`，640×670）：选 `payload.bin` → 解析清单 → 按真实分区清单勾选（名称 / 大小 / 操作段数，全选 / 全不选）→ 输出目录 → 「提取选中分区 / 全部提取」，底部汇总「已选 N / M 个分区 · 合计 xx MB」。
  - CLI `storage payload` 新增 `manifestSize` 与 `list: [{name, size, dataBytes, operations}]`（保留旧 `partitions` 计数）；提取走 `storage payload-extract --file … --out … [--partitions "a,b"] --yes`。
- **Super 合并**（`SuperMergeDialog.slint`，620×520，高级选项展开 580）：固件目录 / 配置文件 / 输出文件，「预演计划」(`--dry-run`) / 「生成 super.img」(`--yes`) 都走真实 `cli storage super-merge`，返回中文报告。
- **镜像与 ROM 工具**（`ImageToolsDialog.slint`，560×600）：AVB 信息、AVB 签名、镜像浏览、小米 OTA 查询、欧加 ROM 直链、scatter 转 XML 六个页签，全部走真实 `cli …` 子命令。
- **ROM 工具箱**（`RomToolsDialog.slint`，620×456，高级选项展开 512）：由主窗覆盖层改为独立顶层窗口，页签（Meta Super 合成 / OFP·OPS 解包）与命令不变。
- 修复「Payload 提取」「Super 合并」此前点进去用不了（页面写死勾选项 / 只跳 Meta Super 页签）的问题；`kernel` 库层新增 `avb.rs` / `imagefs.rs` / `device_codes.rs` / `xiaomi_ota.rs` / `oplus_rom.rs` / `payload_manifest.rs` / `scatter_xml.rs` / `storage_brand.rs` 等（详见 `docs/source-bundle-review-2026-12-31.md` §八）。

### 字库牌子（MiUfsProbe 同口径）接进 EDL 信息界面

- 工作台 EDL 设备信息网格新增第二行「字库」格：取 `edl chip-info` 的 `brandTitle`（如「三星 Samsung」），为空退回 `vendor product` / `type`。
- `edl_bridge::find_programmer` 先走 `storage_brand::find_programmer_in_directory`（`prog_firehose_lite` → `*devprg*` → 其它）再走通用兜底。

### 界面整理

- 删除「安卓工具箱」整页卡片网格（`ui/pages/AndroidToolsPage.slint`），主窗路由 / ROM 工具箱底栏入口 / 页面标题映射同步删除。
- 原卡片工具入口归位：命令行、APK 管理、文件传输、GPT 分区、云端驱动、固件校验 → 顶部「辅助功能 → 安卓常用」；Super 合并 / Payload 提取 / ROM 工具箱 / 镜像与 ROM 工具 → 「ROM功能」菜单。
- 新增顶部菜单「固件校验」：原生文件框选固件 / 镜像 → 1 MiB 缓冲流式 SHA-256 → 写操作日志；本地校验不碰设备（放行订阅闸门、不记刷机记录）。
- 顶部菜单去重，删掉 10 个重复项：快捷操作「MI 助手恢复出厂」「ADB 切换文件传输」「安装 APK 文件」；高级功能「Firehose 重启到系统 / Recovery / FastbootD」；辅助功能「日志诊断」「ADB / Fastboot 直连」；ROM功能「Meta Super 合成」「OFP / OPS 解包」（同一窗口同一页签）。对应死映射同步删除，Rust 分支保留。

### 合规与安全

- 彻底移除小米 EDL 内置免授权签名（`BUILTIN_SIGNATURES` / `decode_builtin` / `authenticate_xiaomi_builtin` 等），设备要求认证时只用用户自定义签名或 OPPO VIP；授权弹窗去掉「小米 · 内置签名」。
- 单文件 exe 资源包新增 `legal/` 目录，随包附带 `LICENSE`、`LICENSE-GPL-3.0.txt`、`THIRD_PARTY-NOTICES*`、`DISCLAIMER.md`；`rootkit/` 增加 GPL 许可全文与 `NOTICE.md`。
- Authenticode 自签名本轮试签后放弃：签名版在本机带 HIPS（`HipsDaemon`）环境写入用户目录被拒（`创建目录失败 … 拒绝访问 (os error 5)`，未签名版正常），且自签证书不受公共信任 → 1.0.19 发布未签名构建；试签产物已丢弃。
- `embedded_bundle::locate_in` 支持 `KCEMBED1` 索引后追加数据（Authenticode 证书表等）：末尾 4 MiB 窗口内向前查找并严格校验 `offset + size == index_start`；新增单测 `bundle_still_located_when_authenticode_signature_follows_index`。

### 测试与产物

- `cargo test -p kun-ui --offline`：bin 151 passed / 3 ignored；27 个集成目标全过。新增 `menu_dedup_contract`（4 条）、`android_tools_page_removed_contract`（3 条）、`storage_brand_ui_contract`（4 条）、`payload_dialog_contract`（4 条）、`image_tools_dialog_contract`（2 条）。
- 单文件产物 `KunClient-1.0.19.exe`：见 `docs/releases/1.0.19.md` 产物一节（大小 / SHA-256 / 签名后 SHA-256 / 线上验收）。

---

## 1.0.15：小米线刷勾选项（保数据 / 清除检测代码 / 回锁）+ 刷后自动切槽 / 回锁 / 重启（2026-12-29）

> 1.0.x 正常版本线。发版说明见 [`docs/releases/1.0.15.md`](docs/releases/1.0.15.md)。

### 小米线刷（Fastboot / FB 模式）新增勾选项

- 选项行改为与 EDL / MTK 页同款的一排复选框：`自动重启`、`保数据`、`清除检测代码`（默认勾选）、`回锁`、`保护分区`。
- **保数据**：改用线刷包里的 `flash_all_except_data_storage.bat`（保留所有数据脚本）；包内没有这个脚本时直接报「包内没有保留所有数据的脚本（flash_all_except_data_storage.bat），请取消「保数据」后重试」，不会偷偷回退成全刷清数据；没有脚本、只按 `.img` 铺表时也不会把 `userdata` / `metadata` 补回分区表。
- **回锁**：优先使用包内的 `flash_all_lock.bat` / `flash_all_lock_crclist.bat`；刷写全部成功后执行 `fastboot flashing lock`。包内没有回锁专用脚本时用普通脚本刷写，完成后同样单独执行 `fastboot flashing lock`。回锁前日志会提示「请确认系统能正常开机」。
- **清除检测代码**（默认勾选）：解析线刷脚本前先把检测 / 校验代码洗掉——丢注释，去掉防回滚检测（`anti_version` / `antirollback` / `anticheck` / `getvar anti` / `%version%` 等）、机型与设备状态检测（`getvar` / `findstr` / `oem device-info`）、`flash crclist` / `flash sparsecrclist` / `flash crc` 校验写入，并截掉 `|| @echo … && exit /B 1` 这类失败中止守卫（只留命令本身，单条失败不中断后续刷写）；只保留 `flash` / `erase` / `format` / `wipe` / `set_active` / `reboot` / `flashing lock` / `oem lock` 以及 `zstd` 解压、`cd` 切目录等前置辅助命令。取消勾选则按官方脚本原样解析与执行。
- 解析完成后的日志与状态会写明：用的是哪个脚本（`flash_all.bat` / `flash_all_except_data_storage.bat` / `flash_all_lock.bat` …）、清除了多少处检测代码与失败中止守卫（附 1 条样例）、是否保数据 / 回锁。

### 刷写完成后自动执行（全部刷写成功后按顺序）

1. **切槽**：脚本里如果有 `fastboot set_active a/b`（或 `--set-active=…`），刷完后执行 `fastboot --set-active <槽位>`；
2. **回锁**：勾选「回锁」时执行 `fastboot flashing lock`；
3. **自动重启**：勾选「自动重启」时执行 `fastboot reboot`。

任一步失败都会在状态里标出「…失败」（如「回锁 Bootloader失败」）并写错误日志，不会静默跳过；多设备时以上命令都带 `-s <serial>`。刷写结果计入操作记录并上报。

---

## 1.0.14：改回系统标题栏 + MI 踢 EDL 修复（2026-12-28）

> 1.0.x 正常版本线。发版说明见 [`docs/releases/1.0.14.md`](docs/releases/1.0.14.md)。

### 界面

- 主窗改回 Windows 系统自带标题栏（含最小化 / 最大化 / 关闭，可拖边改大小）；去掉自绘顶部任务栏（不再引用 `TitleBar.slint`）与猫耳朵装饰，设置里的「猫耳朵」开关一并移除。
- 窗口标题改为「KunClient · Ver x · 个性签名：…」，不再显示「测试版」。
- 设置 / 更新 / 使用条款 / ROM 工具箱 / 新年问候等覆盖层改为铺满整个内容区（原先给顶部 36px 任务栏让位）。
- 设置里的「标题栏装饰」更名「节日装饰」，保留「新年元素 / 查看新年问候」。

### 修复：MI 踢 EDL 无法使用

- 原因：旧实现点击后在 UI 线程同步执行无超时的 `fastboot getvar unlocked`；手机不在 Fastboot（还在系统里 / 没连上）时 fastboot 一直挂在 `< waiting for any device >` 不退出，整个界面卡死。
- 「MI 踢 EDL」「联想/安卓 踢 EDL」「免 BL 进 EDL（oem edl）」改为后台线程执行，`fastboot` / `adb` 调用全部带 12–15 秒超时。
- MI 踢 EDL 先带超时探测 `fastboot devices`；没有 Fastboot 设备但检测到 ADB 设备时自动 `adb reboot bootloader` 并等它进 Fastboot（最多 20 秒）；都没有就明确提示「没有检测到 Fastboot 设备」，不再卡死，也不再弹空白签名窗。
- 已解锁走 `-s <serial> fastboot oem edl`；未解锁走 FDL 签名窗口。签名提交后显示具体结果（已进入 9008 的端口，或没等到端口的原因），不再只显示「完成 / 失败」。

---

## 修复：正式版一键更新报「更新包哈希不匹配」（2026-12-28）

### 原因

- Beta 1.0.12 / 1.0.13 发布脚本把 `update-manifest-beta.json` 同时上传覆盖了正式版清单 `assets/update-manifest.json`，而 Stable 通道仍是 1.0.11（`downloadUrl=/assets/KunClient-1.0.11.exe`）。
- 正式版客户端检查更新时，拿 1.0.13 的清单去校验 1.0.11 的下载包 → SHA-256 不符，报「更新包哈希不匹配（可能传输损坏或被替换）」。1.0.12/1.0.13 为 Beta 通道，本身不受影响。

### 修复

- 线上 `assets/update-manifest.json` 已从 `update-manifest.json.bak-pre-1.0.11-stable` 恢复为 1.0.11 的签名清单（sha256 与 `KunClient-1.0.11.exe` 一致、内置公钥验签通过）；损坏的 1.0.13 清单留档为 `update-manifest.json.broken-beta-1.0.13`。
- 发布脚本 `tmp/release-1.0.13.js` / `tmp/release-1.0.12.js`：Beta 发布只上传 `update-manifest-beta.json`，不再写正式版清单；发布后新增「Stable 清单必须与 Stable 通道版本 / 文件名一致」验收。
- 转正脚本 `tmp/promote-1.0.11-stable.js`：转正时把 `update-manifest-beta.json` 复制为 `update-manifest.json`（先备份），再切 Stable 设置。

### 验证

- `GET /api/v2/app/version?channel=stable` → 1.0.11，清单 1.0.11，直链下载 `KunClient-1.0.11.exe` 实测 SHA-256 一致（Range 206 正常）。
- `GET /api/v2/app/version?channel=beta` → 1.0.13，清单 1.0.13，直链下载 `KunClient-1.0.13.exe` 实测 SHA-256 一致。

---

## 小米线刷勾选项（回锁 / 保数据 / 清除检测代码）与检测代码自动清除（2026-12-28，已随 1.0.15 发布）

### 调整

- 小米线刷刷写卡改为与 EDL / MTK 页同款的一排复选框：**回锁**（用 `flash_all_lock.bat` / `flash_all_lock_crclist.bat`）、**保数据**（用 `flash_all_except_data_storage.bat`）、**清除检测代码**（默认勾选）。回锁与保数据互斥、不能同选；按线刷包根目录实际存在的 `flash_all*.bat` 自动挑对应脚本，包内没有的档位勾不上；下方说明实时显示将使用哪个脚本、清不清数据 / 回不回锁，回锁带 ⚠ 变砖警告。
- 取消勾选「清除检测代码」时按官方脚本原样执行（保留机型校验、防回滚、crclist 校验与失败中止）；勾选时照旧自动清洗：去掉机型校验（`getvar … findstr`）、防回滚校验（`anti_version.txt` / `getvar anti`）、`flash crclist` / `flash sparsecrclist` 校验写入与 `|| @echo … && exit /B 1` 失败中止，只保留刷写命令（`flash` / `erase` / `format` / `wipe`）、`set_active` 切换槽位、`reboot` 自动重启，以及回锁脚本的 `flashing lock` / `oem lock`。
- 清洗后的临时脚本写到线刷包根目录 `kun_flash_auto.bat` 执行（保留 `%~dp0` 语义），结束后自动删除；目录不可写时退回临时目录并替换 `%~dp0`。日志输出清除 / 保留的分类计数与被清除的检测代码样例。

### 最新构建（Rust 客户端 `src/beta-1.0`）同步

- 小米线刷（FB 模式）工作台选项行改为：`自动重启`、`保数据`、`清除检测代码`、`回锁`、`保护分区`。
- 「保数据」改用 `flash_all_except_data_storage.bat`（包内缺失时明确报错，不偷偷回退全刷并过滤 `userdata` / `metadata`）；「回锁」优先使用 `flash_all_lock.bat` / `flash_all_lock_crclist.bat`，并在全部刷写成功后执行 `fastboot flashing lock`。
- 「清除检测代码」（默认勾选）解析前清洗脚本：去掉机型校验（`getvar … findstr`）、防回滚校验、`flash crclist` / `flash sparsecrclist` 校验写入与 `|| … exit /B 1` 失败中止，只保留刷写命令以及 `set_active` 切槽、`reboot` 自动重启；取消勾选则按原始脚本解析。
- 刷写成功后按顺序执行脚本里的切槽（`fastboot --set-active <槽位>`）→「回锁」→「自动重启」（`fastboot reboot`），任一步失败都会在状态里标出。
- 最新单文件构建：`src/beta-1.0/dist-single/KunClient-1.0.15.exe`（1.0.15 正式版，见 [`docs/releases/1.0.15.md`](docs/releases/1.0.15.md)）。

---

## 1.0.11：ROM 工具箱与 Meta Super 合成（2026-12-27）

> 发版说明见 [`docs/releases/1.0.11.md`](docs/releases/1.0.11.md)。已发布 Stable / Beta / Legacy，官网版本同步。

### 增加

- 新增「ROM功能」菜单与「ROM 工具箱」页面：MTK / 欧加官方 ROM 的 Meta Super 扫描、预检与 raw `super.img` 合成。
- Meta Super 扫描按 `MY_MANIFEST/build.*.prop` 的 NV 匹配 `META/super_def.<NV>.json`；多个候选必须显式 `--def`。
- 新增 CLI `storage rom-scan` / `storage rom-build`（`--dry-run`、`--yes`、`--def`、`--out`、`--overwrite`）；默认输出 `<ROM根目录>/ROM_OUT/super.img`，不改原镜像，未确认不写盘。
- ROM 工具箱接入 MTK OFP 查看/解包，并直达 Payload 提取、Super 合并 / 安卓工具箱；生成 super.img 在后台线程执行。
- 本次不包含参考程序中的 QCN IMEI 改写、OPPO 预加载 / 华为 LK / vivo LK 修补等敏感能力。

### 验证

- `kun-storage` 137 项、`kun-cli` 60 项通过（1 项归档测试忽略）、`kun-ui` 22 个测试套件 266 项通过。
- 单文件 `KunClient-1.0.11.exe`（37,239,694 B，SHA-256 `915b216e3b1a79b5c72c1efdfafdd956ae4bf09d503f940eedd04e7731856499`）脱环境冒烟通过；线上两个清单验签通过，直链全量下载哈希与本地一致。

---

## 1.0.9：Beta 通道转正为正式版（2026-12-27）

> 发版说明见 [`docs/releases/1.0.9.md`](docs/releases/1.0.9.md)。同一份 1.0.9 签名包（不改包、不重签）由 Beta 通道正式提升为 Stable 正式版，原正式版 1.0.5。

### 增加

- 一键 ROOT 支持 6 种面具：新增 Magisk Alpha 31100、KernelSU Next v3.4.2 LKM、SukiSU Nova v3.0.0（原 Magisk / KernelSU / APatch 保留）。
- 一键 ROOT 重做为真实完整流程：选面具与原厂 boot / init_boot 镜像 → 脱机修补 → 自动重启进 Fastboot / FastbootD 刷入 → 开机下载校验官方面具 APK 并安装。
- 手机投屏小窗改为 320×288 原生标题栏 + 紧凑胶囊控件，标题栏左上角显示 KunClient K 图标；登录窗 / 主窗 / 投屏 / 授权 / FDL 签名弹窗统一居中（高 DPI、多屏、扣任务栏）。

### 优化

- 一键 ROOT 小窗保持一窗完成：面具 chip 两行排列，切换时下方说明随之更新。
- 随包 rootkit 内嵌各面具修补工具与内核模块；面具 APK 托管于官网 `/assets/root/`，安装前逐字节 SHA-256 校验。

### 修复

- 修复部分设备窗口打开不居中、高 DPI 下偏移的问题。
- 修复手机投屏小窗标题栏不显示 KunClient 图标的问题。

---

## 未发布：rust2 MTK 模式重写（BROM/DA 协议栈，2026-12-20）

> 详细对照与真机验证步骤见 [`docs/rust-mtk-rewrite.md`](docs/rust-mtk-rewrite.md)。**尚未真机验证。**

### 调整

- `kun-mtk` 协议层参考 penumbra 1.1.0 的协议流程重写（仅参考流程/命令码/帧布局，独立实现，不复制 AGPL 源码）：
  统一 `port → connection → da（XFlash | XmlDa）→ session → worker` 分层，删除旧 `brom/transport/xflash/xml_da/xml_session/device_session` 模块。
- UFS 目标分区口径改为 `part_type = LU 序号 + 1`（`UFS-LU2` 为默认 LU），与 penumbra 真机口径一致。
- 命令级 `ERR!`/非零状态不再 poison 会话；只有帧级损坏才判定会话不健康，worker 会自动重连。

### 修复

- `kun-cli mtk`：`info` 真正引导 DA 并输出硬件码 / 版本 / SoC / DA 版本 / 连接代理 / 存储类型 / 协议类型。
- `kun-cli mtk` 新增 `partitions` / `read` / `erase` / `reboot` 子命令；`flash --jobs` 支持 `partition` 按名写入与 `--auth`。
- `kun-ui` MTK 模式：分区表显示设备分区表（失败回退 scatter）；「读分区」「擦分区」接入真实 CLI 链路，擦除带关键分区保护和二次确认。
- `kun-cli`/`kun-ui` 的 MTK 设备操作统一支持 `--verbose` / `--usb-log` / `--xml` 开关。

---

## 4.1.0：正式版回归 Qt 框架（2026-12-19）

> 发版说明见 [`docs/releases/4.1.0.md`](docs/releases/4.1.0.md)。

### 调整

- 正式版桌面端由 Rust + Slint 回归 C++/Qt6，恢复 3.2.0 顶部菜单 + 靛蓝配色与完整功能。
- 版本号 4.1.0 高于 4.0.0，已装 4.0.0 的用户可通过云端更新自动回到 Qt 正式版。

### 修复

- 服务端支付页按套餐跳转对应爱发电商品页（月度 / 年度不再混用同一链接）。

---

## 1.1.0：订阅系统上线（2026-12-18）

> 发版说明见 [`docs/releases/1.1.0.md`](docs/releases/1.1.0.md)。

### 增加

- 订阅系统：月度 ￥28 / 30 天、年度 ￥128 / 365 天；爱发电付款自动开通，支持备注用户名自动认人与订单号认领。
- 客户端新增订阅窗口（状态、套餐、认领、兑换码、打开爱发电），工作台状态栏常驻订阅状态。
- 控制台新增「订阅」管理页：统计卡、待认领订单绑定 / 作废、手动开通。
- 新注册账号自动 7 天试用；`subscription_enforced=0` 可一键回滚为全放行。

### 优化

- 订阅到期后只锁设备与刷机功能，登录、日志、更新、设置等非设备功能保持可用。

### 修复

- 操作日志行首时间戳恢复 12px，与正文一致。
- 设置页补充 Beta 更新开关说明。

---

## 1.0.0：Rust 重写版正式发布（2026-12-18）

> 发版说明见 [`docs/releases/1.0.0.md`](docs/releases/1.0.0.md)。

### 增加

- 高通功能新增 Firehose 重启到系统 / Recovery / FastbootD。
- 生成 OCDT 改为弹窗选择平台、机型、项目号、配置变体与 OSIG。
- ADB 与 Fastboot 直连合并为同一个命令行入口。

### 删除

- 删除「制作 GKI 镜像」入口。

### 优化

- 操作日志改为通俗中文，结果标记统一放在行尾。
- 设置页简化为单列布局并去掉侧边栏。
- OPPO / 一加 / realme 的 VIP 验证改为选择引导文件时自动识别。

### 修复

- 修复「设备管理器」无法打开的问题。
- 修复 Beta 云端更新读取旧签名清单的缓存问题。

---

## 3.2.0：顶部菜单与新配色（2026-12-17）

> 发版说明见 [`docs/releases/3.2.0.md`](docs/releases/3.2.0.md)。

### 增加

- 设置与关于新增「接收 Beta 测试版更新推送」勾选，按需请求 `channel=beta|stable`。
- 控制台新增云端更新 Beta 通道配置；桌面端 / 官网 / 控制台统一为靛蓝主题配色。

### 优化

- 桌面端左侧边栏改为顶部菜单栏，整体字号、卡片与窗口尺寸收紧一档。
- 官网与控制台改为紧凑精工浅色布局，控制台改为顶部导航与下拉菜单。

### 修复

- 修复日志框空状态提示在窗口缩小时未跟随视口尺寸的问题。

---

## 1.0.0-beta-20261212：Rust 重写版测试发布（2026-12-12）

> 发版说明见 [`docs/releases/1.0.0-beta-20261212.md`](docs/releases/1.0.0-beta-20261212.md)。
> ⚠ 本版是 **Rust 重写版的测试发布**，版本号低于现有正式版 3.1.7，
> 已安装 3.1.7 的用户**不会收到更新提示**，需手动下载。

### 增加

- 小米 888 及更早机型支持**内置兼容签名**：`configure` 收到
  `Only nop and sig tag can be recevied before authentication` 时自动尝试并重试，
  用户无需手动准备认证文件。888 之后的机型改由授权窗口让用户粘贴签名。
- 联发科新增存储模型（eMMC 三地址空间 / UFS 各 LU 独立寻址）、A/B 槽位（bootctrl）、
  安全配置（seccfg）与 RPMB 帧解析。
- 设置与关于从整页改为**弹窗**：关掉即回到工作台；设置改左导航 + 右内容五分区结构。
- 联发科菜单新增四个只读解析项（分区表 / A/B 槽位 / 安全配置 / RPMB）。

### 优化

- 操作日志**自动滚动**到最新一行（此前刷机时最后几行报错根本看不到）。
- 选择引导与资料改用系统原生文件窗口，打开从近 2 秒降到毫秒级。

### 修复

- 联发科分区表解析：修正 GPT 头定位与分区项偏移计算，
  完整镜像下分区不再被读成空（此前头偏移被重复累加）。
- 关于页刷机成就改为真实统计，不再前 9 项恒亮的假读数。

## 免费版（2026-12-04）

> 产品模式变更：**全部功能免费开放**。登录窗口与真实账号密码 / 验证码 / 密钥校验保留，
> 登录后不再有任何订阅、会员等级、卡密、试用期限、功能付费墙或每日次数限制。

- 客户端：`SubscriptionGate` 只检查登录态；状态栏与设置页改为「免费版 · 全部功能可用」；
  订阅引导弹窗与管理订阅入口下线，CLI 未登录时给出「请先登录」提示（错误码保持兼容）。
- 服务端：`entitlementOf()` 恒放行且 `enforced=false`，订阅/支付配置默认关闭；
  JWT 登录、封禁与申诉链路不变。
- rust2 平行实现、官网 / 条款 / 免责声明文案同步为免费版；使用条款升至 v8（客户端 / 服务端 / 控制台一致）。
- 原订阅系统文档 `docs/subscription-system.md` 标记为历史文档，仅供旧数据兼容参考。

---

## 3.1.8：GPT Patch 的 CRC32 补丁真正落地（2026-11-29）

> 发版说明见 [`docs/releases/3.1.8.md`](docs/releases/3.1.8.md)。

### 修复

- 🔴 `patch*.xml` 里 `value="CRC32(start_sector, num_bytes)"` 的补丁从来没被真正应用过：
  Rust 版把表达式判成无法求值后**静默跳过**（真实 Lenovo TB-J607F 包实测每包 24 条全跳过），
  C++ 版更糟 —— `resolvePatchExpression` 返回 false 后直接 `fail()`，**整次刷写判失败**。
  后果是 GPT 头的「分区数组 CRC / 头 CRC」补不上，只能靠 loader 的 `fixgpt` 兜底，
  不支持 fixgpt 的机型会刷完卡开机或报分区表校验告警。
  现两侧都改成**按 XML 顺序逐条应用、遇到 CRC32 先回读设备当前内容再算**：前面的 patch
  已经落盘，算出来的就是最终该写进头里的值。真实固件实测由「应用 54 条 / 跳过 24 条」
  变为「应用 78 条 / 跳过 0 条」。
- 🟠 C++ 侧 `start_sector="5."` 这类 Trace32 尾点写法被判「表达式解析失败」：现按 `5` 处理，
  与 Rust 侧口径一致。

### 改进

- 新增可单测的补丁表达式模块：Rust `kun-storage::patch`、C++ `core/PatchExpression.{h,cpp}`。
  两侧规则逐条对齐，并保持 fail-closed：缺容量不按 0 求值、减成负数拒绝、求值结果只放行
  十进制 / `0x` 十六进制（防 XML 属性注入）、语法坏掉的 `CRC32(...)` 退回失败路径而非当成 CRC=0。
- 被跳过的 patch 不再只报一个总数：逐条给出文件名 + LUN + 表达式 + 原因；汇总行区分
  「普通补丁」与「设备侧 CRC32 补丁」的条数。

### 已知问题

- 本次为代码 + 单元测试 + 真实固件解析验证，**未做新的真机刷写回归**（本机无 9008 设备）。
- MTK / OPPO VIP 相关功能本版不涉及。

---

## 1.0.0-beta-20261129-r2：重启修复（Rust 测试版，未上线）

- 🔴 `adb reboot` 可能一直等设备断链而卡死界面：adb/fastboot 调用加 12 秒硬超时，超时即终止子进程。
- 🔴 重启动作改后台线程执行，UI 不再被外部工具阻塞。
- 🟠 adb/fastboot 都探测不到设备时（设备停在 9008/EDL），自动走 EDL Firehose 复位。
- 真机验证：COM3/9008 下点「重启到系统」，EDL reset 成功下发，设备回到 ADB 并正常开机。
- 产物 `20261129-r2`，`cargo test --workspace` 444 项全绿。

---

## 1.0.0-beta-20261129：真机回归 + 调用链修复（Rust 测试版，未上线）

> 发版说明见 [`docs/releases/1.0.0-beta-20261129.md`](docs/releases/1.0.0-beta-20261129.md)。

### MI 踢 EDL 移植 C++ FDL 流程

- 快捷操作「MI 踢 EDL」不再只是 `adb reboot edl`，改为 C++ `XiaomiEdlPage` 同款 FDL：
  fastboot 端口 → `getvar unlocked` → `getvar token` 读 blob → FDL Auth 窗填 sig →
  仅上传 sig 的临时文件 `stage` → `oem edl` → 以 9008 端口出现为判据等待。
- 新增 CLI `edl fdl-mi --phase token|enter` 与 Slint `FdlDialog.slint`；新增 blob/sig 解析单测。
- `cargo test --workspace` 449 项全绿；CLI/UI 已部署到 beta 目录。需小米真机在 Fastboot 下完成全流程实测。

---

### 重启菜单通道修正

- 🔴 快捷操作「一键重启」探测不到设备就早退，adb/fastboot 一次都没被调用。现无条件先跑 adb、
  失败再跑 fastboot，并回显两条工具的真实报错；新增 3 项单测证明工具确实被发出。
- 🟠 高通功能补 EDL 通道：新增 CLI `edl reboot-to --target system|recovery|fastbootd --yes`
  （跨 LUN 写 misc BCB + 回读校验 + Firehose 复位），菜单新增对应 3 项。
- `cargo test --workspace` 449 项全绿；修复版 CLI/UI 已部署到 beta 构建目录，
  并打包为 `20261129` 本地测试版。

---

## 1.0.0-beta-20261128-r2：真机回归缺陷修复（Rust 测试版，未上线）

> 2026-11-28 在 TB-J607F（COM3 / 9008）做完整真机回归后修复，全部已真机复验；
> 报告见 [`docs/real-hardware-regression-20261128.md`](docs/real-hardware-regression-20261128.md)，
> 发版说明见 [`docs/releases/1.0.0-beta-20261128-r2.md`](docs/releases/1.0.0-beta-20261128-r2.md)。

### 修复

- 🔴 大分区 RAW 读会卡死设备：`sens-read` 读 32 MB `persist` 时按默认 8 MiB payload 一次请求，
  撞上串口 4 MiB 填充预算而超时，设备继续推数据导致 Firehose 失联（需排空 24.8 MB + 复位才恢复）。
  现 RAW 读按 1 MiB 分片，且 CLI 把 configure 协商出的 payload 灌进 FirehoseClient；`edl reset`
  复位前先排空残留串口数据。
- 🟠 `baseband-backup` / `oem-unlock` / `sens-read` / `sens-write` 固定查 LUN0：TB-J607F 的
  `devinfo`/`modem` 在 LUN4、`modemst*`/`fsg`/`fsc` 在 LUN5，导致「未找到分区」。现未指定 `--lun`
  时自动跨全部 LUN 发现（`--lun` 仍可显式限制）。
- 🟡 `chip-info --resume` 只输出空白身份字段：现明确输出 `identityComplete:false` 与原因说明。
- 🟡 `flash` 在设备仍停在 Firehose 时只报 Sahara 超时：现追加「改用 --resume / 先 edl reset」提示。
- 🔴 UI 自动端口选中无设备的 COM1：`available_ports()` 现按 9008 / QDLoader / Qualcomm 优先排序，
  「扫描端口」和未指定 `--port` 的动作不再打到空通信口（单测覆盖）。

### 测试

- 新增 5 项回归测试（4 MiB 传输预算下的分片读、payload 合法性、跨 LUN 默认范围、分片上限、
  9008 端口优先排序），`cargo test --workspace` **440 项全绿**；修复版 CLI/UI 已部署进
  `beta-20261128` 构建目录（原版留 `.bak-pre-regression-fix` / `.bak-pre-ui-bridge-fix` 备份），
  并用 UPX/IExpress 打包为 `20261128-r2` 本地测试版。
- 真机复验：32 MB `persist` 读取 36 MiB/s 成功；跨 LUN 备份出 204 MB ×2 modem 与 120 MB fsc；
  `oem-unlock`（不带 `--lun`）定位 LUN4 成功并回滚；终态设备正常开机。
- UI 层调用真机测试：新增 hardware-gated `ui_bridge_real_device_matrix`，直接驱动按钮所用的
  `run_ui_command()`，8 项（端口/握手/自动发现引导/读 GPT/write·erase 映射+dry-run/chip-info/复位）全通过；
  新增端口排序单测，`cargo test -p kun-ui` 全绿。详见报告第 9 节。

---

## 未发布：工作台分区表回填 / 选包对齐 C++

### 新增 / 改进

- 「连接并读分区」读回 GPT 后现在会把分区名与容量直接铺进左侧分区表（原来 CLI 已发出 `gpt` 事件但 UI 没消费，只有日志显示「完成」、表一直是空的）；已有 rawprogram XML 会按 label 重新绑定镜像。
- 修复「日志已读到 N 个分区、表格仍为空」：UI 回填不再依赖全局窗口弱引用，改用工作线程 `UiSink` 里已被日志验证可用的窗口引用；真机验证前用假 GPT 数据端到端确认表格可渲染（`set_rows=2`、UI 行数=2）。
- 修掉「设备已连接但读表失败」的常见状态：App 重启后进程内会话缓存为空，而设备还停在上次会话的 Firehose 里，Sahara 握手必然超时。现在检测到该错误会自动改用 `--resume` 重试一次，不必手动复位设备。
- 「选择资料」改为 C++ 同款：多选 rawprogram*.xml，解析后按 label 绑镜像 / 无 GPT 时直接铺表；新增「自动选择」按钮按目录自动发现 XML 并顺手识别同目录引导（含 9008devprg 多镜像清单）。
- 「选引导」不再顺手改写「资料目录」：两者是独立动作，用户没选资料就绝不在资料框里自动填路径；启动时也只恢复引导，不恢复资料目录。
- 文件/文件夹选择弹窗的标题与过滤器全中文，并在弹窗线程上强制 `zh-CN` UI 区域设置（弹窗自带的「文件名 / 打开」等仍由 Windows 系统语言决定）。
- 操作日志改为结构化列表：时间戳 + 等级色条 + 按级别着色的正文（成功绿 / 信息蓝 / 错误红，错误行浅红底），头部显示条数并提供「复制 / 清空 / 导出」；保留新日志自动滚到底。
- UI/流程优化：路径框改为**单击**即弹出选择（原来只认双击）；删掉重复的「官方引导 / 查找分区」空行；顶部菜单加悬停胶囊；信息区补齐「端口」格；状态胶囊改为真实反映「已连接 / 等待连接」；任务运行中禁用 EDL 动作按钮，避免串口被重复占用。
- 加动效：按钮/磁贴/输入框的悬停描边与底色、菜单项悬停、分区行勾选、日志行底色、状态灯切换、停止按钮、进度条填充都加了 100–200ms 缓动，交互更顺滑。
- 「读分区表」/「连接并读分区」改为一次读取 LUN0~6（CLI 新增 `--all-luns`，逐 LUN 发 `gpt` 事件；不存在的 LUN 跳过），移除工作台的 LUN 下拉框。
- 分区表改成树形：按 LUN 分组，可点分组头展开/收起（默认展开 LUN0），子行缩进显示；勾选/选镜像改用稳定下标，插入分组后不错位。真机验证：一次读到 6 个 LUN、共 86 个分区。
- 日志降噪：协议层 `Firehose: INFO/NAK`、`supported functions`、`MaxPayloadSize`、Sahara 唤醒等细节不再写进界面；原始输出归为「详细」级别；新增「简洁 / 详细」切换，800ms 内重复文本自动合并为一条；新日志到达后延迟一拍自动滚到底部。
- LUN 树展开箭头改用 `+ / -`（原 Unicode 三角符号在部分字体下不显示）。
- 测试版开放全部功能：恢复「写分区 / 读分区」按钮和菜单里的刷写/备份动作；修复 `flash` 缺 `--yes`、`read` / `erase-part` 缺 `--partition` 导致失败的问题（按勾选的分区下发，未勾选会明确提示）。
- 订阅卡密改为「全局总次数 + 每账号一次」：新增 `redeem_code_uses` 表（`code_id,user_id` 联合主键）做原子占位，同一账号重复兑换返回 `CODE_ALREADY_USED_BY_USER`，其他账号仍可兑掉剩余次数；管理员列表新增 `usedUsers`；删除卡密/注销账号时清理使用记录。新增契约测试覆盖 A 用→A 再用被拒→B 可用→C 次数用完被拒。
- 保护分区标色按 C++ 名单同步（persist / modemst1 / fsg / oplus* 等）。
- 修好「顶部菜单栏点了没反应」：下拉菜单项的 TouchArea 没显式尺寸，默认 0×0 收不到点击；已补 `width/height: 100%`，并改为先派发动作再关弹窗。真机 UI 实测：点「快捷操作 → 重启到系统」后日志出现 `m:reboot-system` 并执行 adb。

## 未发布：工作台「选引导」支持 9008 多镜像 XML

### 新增 / 改进

- 工作台「选引导」文件对话框现在可直接选择 `qsahara_device_programmer.xml`（9008devprg 这类开发引导包），选中即按清单核对同级 8 个镜像并写回引导路径；资料目录自动发现也优先识别该清单。
- Rust EDL 链路（CLI → Sahara）新增多镜像上传：按 XML 里的 `image_id` 逐个回发镜像，引导镜像发完后设备直接进 Firehose 也能正常交接；清单/镜像缺失在开串口前就失败，不让设备卡在 Sahara。
- 新增解析与协议单测（8 镜像清单、路径穿越/重复 ID 拒绝、按 id 回发、目录发现优先级）。

## 未发布：MTK 协议栈移植（参考 MultiFlash-Tool / SakuraEDL 初始提交）

> 参考仓库初始提交含完整 mtkclient C# 栈（迁移到 Qt 时删除），本次移植其中不依赖外部 payload 的部分。

### 新增 / 改进

- DA1/DA2 哈希：`MtkDaPatch` 定位 DA1 中的 SHA-256/SHA-1 槽位，补丁 DA2 后重算哈希写回；支持 V5/V6 回退搜索、去签名、DA.SLA 禁用与 Carbonara 已补丁检测。纯离线文件处理。
- BROM 扩展查询：GET_BL_VER(0xFE)、GET_PL_CAP(0xFB)、GET_ME_ID(0xE1)、READ16_A2(0xA2)、BROM 寄存器访问(0xDA)；新增看门狗禁用、ResetToBrom 与 RAM 转储（DumpBrom/DumpPreloader）。
- BROM SLA：`MtkSla` 实现 0xE3 challenge-response（PKCS#1 v1.5 type-1 + 字节交换 + 大整数 ModPow），密钥由调用方注入，**不捆绑任何厂商密钥**。
- DA SLA：XFlash 新增 `SET_REMOTE_SEC_POLICY` 签名上传；XML 侧沿用已有 `SECURITY-SET-FLASH-POLICY`。签名均由调用方提供。

### 已知问题

- USB CDC 控制传输、73 芯片 BromConfig 表、Kamakiri/Amonet/Hashimoto/HeapBait 利用链、DXCC/GCPU/SEJ/CQDMA 硬件加密引擎尚未移植；这些依赖仓库未提供的外部 payload 与真机验证。
- 全部 MTK 改动尚未真机验证；已通过 44 项单元测试（含 70 项 MTK 协议断言）。

## 未发布：EDL 协议栈对齐（参考 MultiFlash-Tool / SakuraEDL）

### 新增 / 改进

- GPT CRC：读表时提示头/分区数组 CRC 不匹配（不阻断解析）；独立写 GPT 与 rawprogram 的 GPT 条目在 program 前重算 CRC，避免 loader 因陈旧 CRC 拒写。
- fixgpt：XML 刷机写完 GPT / 应用 patch 后按多策略回退尝试修复（4 种 lun=all 变体 → 逐 LUN × grow 组合）；不支持 fixgpt 的 loader 只记日志，不判刷机失败。
- Sahara PK Hash：设备回传多个相同哈希槽位（3×32 / 3×48 字节）时只取首个唯一块，避免同一设备在不同 loader 下指纹不一致。
- 启动激活：只在 patch XML 成功应用后，回读 GPT 按 A/B 属性判槽再激活；无 `*_a`/`*_b` 后缀分区时跳过 `setbootablestoragedrive`（UFS 强行 LUN0 会导致刷完无法开机）。此前无条件按存储类型发送 value=1/0 的行为已移除。

### 已知问题

- 以上 EDL 改动尚未真机验证（本机无对应设备）；已通过 44 项单元测试。

## 3.1.7：设备主页全量重排版（2026-11-18）

### 新增 / 改进

- 设备主页改为**单栏沉浸式**；Hero 通栏横幅，新增 Bootloader 解锁状态药丸（ADB verifiedbootstate / fastboot getvar unlocked 自动采集，未知时隐藏）。
- 读数改为通栏 1×4 砖（型号 / Android 版本 / 电量 / 分辨率）；读数区由三列网格改为**列表**，空值不占行，无设备时整块隐藏并轻提示。
- 快捷操作合折叠：标题行常驻、默认收起；展开后为 6 瓦片 + Fastboot 专用行。
- 更新链路全程 session log：检查 → 下载 → 校验 → 安装/替换 → 重启，关键节点均有日志；新进程启动对照 pending 并记录成功/未完成。

### 已知问题

- 全部 MTK / EDL 相关改动仍未真机验证；本版不涉及。

## 3.1.6：首页读数区留白提示（2026-11-18）

### 修复

- 🟢 首页只读读数区隐藏后补充「连接设备后显示详细读数」轻提示，避免大片空白。

### 已知问题

- 全部 MTK / EDL 相关改动仍未真机验证；本版不涉及。

## 3.1.5：更新流程修复 + 首页整理（2026-11-18）

### 修复

- 🔴 刷写分区确认弹窗可能溢出屏幕、确认按钮点不到：映射列表截断展示，其余折叠为计数；`ThemedMessageBox` 增加按屏幕计算的高度 / 滚动兜底。
- 🟢 首页只读读数区：删除与四块读数砖重复的字段，有值才显示、空值不占位；未连接时整块隐藏，不再出现一屏「-」。

### 已知问题

- 全部 MTK / EDL 相关改动仍未真机验证；本版不涉及。

## 3.1.4：更新过程可见、结果可确认（2026-11-18）

> 针对线上反馈「更新进度条都没有，用户不知道有没有更新成功」的修复版。

### 新增 / 修复

- 更新进度重做：点击升级后显示**下载百分比 + 已下载/总大小（MB）**，以及「下载 → 校验 → 安装 → 重启」四个阶段；下载按各分段已写入字节实时汇总，不再只在分段完成时跳变。
- 安装版更新不再由主程序直接启动安装器：新增等待脚本，按「主程序退出（文件解锁）→ 静默安装 → 自动拉起新版本」固定顺序执行，消除安装器遇到 `KunClient.exe` 被占用而静默失败的竞态。
- 安装完成后自动回来：安装版由等待脚本重启；便携版由替换脚本重启。结束时会明确提示「更新成功」，不再出现「窗口消失、不知道成没成功」。
- 新增更新结果标记：退出前写入目标版本，新进程启动时对比 —— 一致弹「更新成功」；不一致弹「更新未完成，当前仍是 vX」，失败不再静默。
- 安装器兼容旧客户端：静默安装遇到目标程序占用时会等待其退出（最多 60 秒）；覆盖升级成功后自动启动新版本。因此 3.1.2 / 3.1.3 客户端这一跳即使没有等待脚本，也能在装完后自动回来（旧版本的下载进度 UI 受二进制限制无法补）。
- 安装器新增 `/NOLAUNCH`（内部参数）：新版客户端自更新时由等待脚本负责重启，避免安装器与脚本双开。

### 已知限制

- 安装阶段会短暂出现一个更新窗口（等待脚本），请勿关闭；这是静默安装期间唯一的可见反馈。
- 若安全软件拦截静默安装，会提示「更新未完成」并保留旧版本，需要手动下载安装包。
- 全部 MTK / EDL 相关改动仍未真机验证（本机无对应设备），与本版更新链路修复无关。

## 3.1.3：MTK 功能补全——读回/擦除按钮接线 + XML DA 引导（2026-11-18）

> 基于 mtkclient（GPLv3）的**协议事实**重新实现，代码独立编写，无 GPL 代码移植。

### 新增 / 修复

- 🔴 MTK 页「读回」「擦除」按钮之前从未接线（2026-11 排查时只接了「写入」），点了没反应；现已按「写入」同款接上（各自带授权门 / 忙碌门 / 空表检查；擦除自带不可回滚确认与保护分区二次确认）。
- 🔴 XML（文本）DA 从「唯一未实现」补齐：`bootDaXml()` 完整实现 —— 设备上线先发 `CMD:START` 上线宣告（对应 XFlash 的 1 字节 0xC0）→ `CMD:SET-RUNTIME-PARAMETER`（`<version>1.1</version>`，`initialize_dram=YES`）→ `CMD:HOST-SUPPORTED-COMMANDS` → `CMD:NOTIFY-INIT-HW` → `CMD:SET-HOST-INFO` → `CMD:BOOT-TO` stage-2（`CMD:DOWNLOAD-FILE` 上传 + `CMD:END`/`CMD:START` 收尾）→ stage-2 会话初始化；每条命令按 `OK → CMD:END → ACK → CMD:START → ACK` 完整消费（单帧应答的旧 DA / 假设备走短窗口容忍）。
- 新增 `GET_TARGET_CONFIG`（0xD8）只读诊断：刷机前打印设备安全位（SBC/SLA/DAA/…），SLA 置位时提前警告（与其让用户等到 `SEND_DA` 报 `0x1D0D` 再满头问号）；读不出来不影响刷机。
- 新增 `SECURITY-SET-FLASH-POLICY` SLA 签名上传（用户自带签名；本实现不含任何 MediaTek SLA 私钥，不绕过任何校验；暂无 UI 入口）。
- MTK 页新增「XML DA（实验性）」开关（默认关，QSettings `mtk/experimentalXmlDa`）；整条文本 DA 路径**未真机验证**，引导失败设备需重新拔插回 BROM。
- 修：XML 写盘 / 上传分块超过通道 `maxWritePacket`（LibUsb 端点 < `packet_length`）会被 `sendDataPacket` 拒收 —— 现按 min(packet_length, 通道上限） 分块。
- 假设备回归新增 [21] XML DA 启动链路（上线宣告 / 帧序断言 / BOOT-TO / ERR! / 单帧容忍）与 [22] GET_TARGET_CONFIG；夹具写入位置从系统 Temp 改为 exe 目录（本机安全软件按应用拦截 Temp 写入，表现为「拒绝访问」而与 ACL 无关）。
- 一并随本轮发布的还有 erase 哨兵修复（首/尾 2 点 → 首/1/4/1/2/3/4/尾 5 点；擦前全零的哨兵不再被当成擦除证据 —— 显示成功但实际没擦掉）；同样**未真机验证**。

### 已知限制

- 全部 MTK 改动仍未真机验证（本机无 MTK 设备）；XML DA 的帧序列只有假设备级别验证。首条命令若报 `ERR!` 或收不到 `CMD:START`，排查方向见 `MtkDeviceSession.cpp` 注释。
- `jumpDa64`（0xDE）：参考实现自身也从未调用，保持不实现。
- XFlash extensions（0x4FFF0000）：无 spec，保持不实现。
- OTP / Efuse 烧录：永久性操作，无实机不实现。
- SLA 签名前置：不嵌入任何私钥；只做「用户自带签名上传」（协议能力 + 假设备测试）。

## 3.1.2：软更新提示 + 升级成功庆祝（2026-11-17）

> 补丁版本。改动详情见 `docs/releases/3.1.2.md`；弹窗文案见 `docs/releases/3.1.2.update.txt`。

### 增加

- 启动时若发现有新版本（非强制更新），从状态栏上方滑出轻量提示条「发现新版本 vX.X.X · 前往关于页更新」，不阻断操作。
- 刚从旧版本升上来的第一次启动，触发彩带粒子 + chime +「升级成功」窗口，致谢用户。
- 点击「立即下载并升级」后弹出进度窗，实时显示已下载 MB / 总 MB、百分比和进度条，完成后自动消失。

## 3.1.1：修复投屏连接后设备黑屏（2026-11-17）

> 补丁版本。改动详情见 `docs/releases/3.1.1.md`；弹窗文案见 `docs/releases/3.1.1.update.txt`。

### 修复

- 投屏 USB 连接后设备屏幕自动熄灭：此前无条件给 scrcpy 附带 `--turn-screen-off`（画面仍镜像）——
  从旧版移植来的默认行为，没有 UI 入口也没有说明，用户感知为故障。
- 行为区新增「熄屏投屏」开关，默认关闭（手机屏幕常亮）；勾选后恢复熄屏（画面依旧镜像）。
- 「息屏投屏」快捷键说明同步更新。

## 3.1.0：EDL「云端引导」：官方固件提取向导 + 云端目录（2026-11-17）

> 小版本。改动详情见 docs/releases/3.1.0.md；弹窗文案见 docs/releases/3.1.0.update.txt。

### 新增

- EDL 页引导选择框右侧新增「云端引导」入口：合理使用提示 + 官方固件获取途径（云端目录 /api/v2/firmware/catalog，仅官方链接，不含固件 / 引导文件本体；服务器拉不到时自动回退内置清单）+ 从官方固件一键提取（选择固件目录 → firehose 候选自动识别；欧加 OPPO VIP 三件套 DevprgProgrammer*.melf + Digest_DDR.bin + Sign_DDR.bin 识别后一键回填并自动勾选 VIP 模式）。
- 日志界面重做：日志面板全部取主题令牌（浅色雾白 / 深色深色），取消固定黑底、斑马纹与 `│` 分隔符；故障行用主题级 WarningBg / DangerBg。
- 关于页追加：6 枚新成就徽章（百战不殆 / 刷机马拉松 / 神之一手 / 考古学家 / 夜深人静 / 机海战术）；「今日刷机黄历」娱乐签入口；logo 五连击彩蛋（彩带 + 宠物 XP）。

### 工程化

- kc/cloud/FirmwareCatalog：云端目录解析（仅 https / 去重 / 100 条上限）+ 内置兜底；新增 kc-firmwarecatalog-tests。
- 新增 kc-cloudguide-ui-tests（对话框装配回归：VIP 回填 / 候选应用 / 目录兜底）；共 42 项 ctest；新增 --log-demo 验收探针。
- 服务端新增 `/api/v2/firmware/catalog`（公开端点，`assets/firmware/catalog.json` 丢文件即生效；已随 2026-11-17 上线）。

## 3.0.3：GUI 安装快捷方式修复（2026-11-17）

> 补丁版本。改动详情见 `docs/releases/3.0.3.md`；弹窗文案见 `docs/releases/3.0.3.update.txt`。

### 修复

- **GUI 双击安装后没有任何快捷方式**——`_beginthreadex` 拉起的解压工作线程里 COM 从未初始化，
  `CoCreateInstance(CLSID_ShellLink)` 直接 `CO_E_NOTINITIALIZED`，桌面/开始菜单两个快捷方式全部落空；
  静默安装不受影响（走主线程，COM 已初始化）。现已在工作线程内 `CoInitializeEx`（含 `CoUninitialize`）。
- 快捷方式创建流程逐步检查 HRESULT（CoCreateInstance/SetPath/.../Save），失败带阶段名+错误码；
  瞬态失败重试一次；`SHGetKnownFolderPath` 失败时回退 `%APPDATA%\...\Programs` / `%USERPROFILE%\Desktop`。
- 快捷方式失败不下沉到日志：GUI 完成页直接告知原因；静默模式写日志。

## 3.0.2：自动更新链路修复（2026-11-17）

> 补丁版本。改动详情见 `docs/releases/3.0.2.md`；弹窗文案见 `docs/releases/3.0.2.update.txt`。

### 修复

- **自动更新从没接线**：`UpdateService` 写完没有任何调用点（「检查更新」入口随 2.0.6 删除）。
  现在启动静默检查 `forceUpdate=1` 的落后版本 → 阻断窗强制升级；关于页恢复「检查更新」卡；
  非强制更新静默不打扰。
- **安装版自动更新恒失败**：线上版本接口只发下载地址，此前客户端找不到 `setupUrl`/`setupSha256`/`setupSig`，
  安装版恒提示「服务器未提供安装包」。客户端现在从 `downloadUrl` 派生 Setup 文件名，
  并在缺哈希/签名时补拉静态 `<包>.sig.json` 做验签（ECDSA 内嵌公钥不变，安全失败关闭）。
- 更新验签失败：便携版自更新通道此前同样过不了校验，一并恢复。

### 工程化

- `kc::tools::XmlAutoBind`：XML→GPT 绑定匹配纯逻辑抽出，新增 `kc-autobind-tests`。
- `AppSettings::load()` 公开静态（测试/CLI），新增 `kc-settings-tests`（temp LOCALAPPDATA 隔离）。
- CI：`.github/workflows/ci.yml` + `tools/ci-local.sh`（构建 + 41 项 ctest + release-check + release-popup）。
- theme-contrast-tests 补链 AppSettings（全量重建暴露的隐藏链接缺失）。

## 3.0.1：XML 刷机自动绑定修复（2026-11-17）

> 补丁版本。改动详情见 `docs/releases/3.0.1.md`；弹窗文案见 `docs/releases/3.0.1.update.txt`。

### 修复

- 先读 GPT 再选 rawprogram XML 时，勾选设备分区点「写入」全量提示「还没有指定镜像」。
  现按包 `label`（大小写不敏感、精确匹配）自动绑定到 GPT 行；无对应行 / META 免合并 super 不绑定；
  多套方案同 label 先绑的先用，其余跳过并落日志；绑定后即时刷新镜像列 / 状态列 / 统计条。
- 「写入」主按钮随状态改文案：勾选 N 个 →「写入选中 N 项」；没勾选 + 已载 XML →「整刷 XML」；
  消除「没勾选点写入会整包刷」的隐式路由歧义。
- 「刷写镜像未选择」警告：只列前 40 个分区名 +「（共 N 个）」；已载 XML 时引导整刷，
  未载时引导逐行选镜像。
- 分区表下方信息条新增「已绑定镜像 N」；两种载入时序（先选 XML 再读表 / 先读表再选 XML）都覆盖。
- 安装包缺失第三方许可证文本（3.0.0 宣称随包附带）：`build-installer.sh` 从仓库根复制
  `THIRD_PARTY-NOTICES*.txt` 打进包，安装后落在 `<安装目录>/licenses/`；缺文件直接构建失败。

## 3.0.0：设备主页重做 · 主题色 · 自定义界面字体（2026-11-16）

> 合规收官 + UI 体系升级。改动详情见 `docs/releases/3.0.0.md`；弹窗文案见 `docs/releases/3.0.0.update.txt`。

### 增加

- 设备主页整页重排（左本机设备面板 + 右操作栈，整页一屏）：大圆形字形 + 模式着色；型号/Android/电量/分辨率四块读数砖；21 项只读读数三列展示；6 块快捷操作瓦片（带图标）；Fastboot 专用一行；就绪检查横向双轨；最近刷机拉满；执行日志默认折叠。
- 设置的「强调色」更名为「主题色」：预设 7 → 12 色（新增靛蓝/玫红/翠绿/品红/暖棕）；过暗颜色自动 WCAG 校正提亮/压暗，深色主题下不再「融」进背景。
- 设置新增「界面字体」：选择本地 .ttf / .otf / .ttc 文件即时全应用生效；「恢复默认」还原系统字体。
- 侧栏「工具」组去掉「快捷指令」入口；数据模型保留。

### 删除

- 「快捷指令」编辑器页 `ShortcutsPage.{h,cpp}`、入口、`AppIcon::Command`、`shortcutsPageVisible`。

### 修复

- 环境检测默认改为「关闭」（老配置中显式写过 true 的一律不沿用）。新增 `AppSettings v4` 迁移把所有老配置的 `envCheckEnabled` 统一改为 `false`。
- 设置页「诊断与日志」新增显式开关「检测运行环境匿名上报（启动时生效）」；`MainShell` 启动不再自动开。
- 使用条款 v7（`DisclaimerDialog::LegalVersion` 6→7）：补订阅制与环境检测两节；老用户进入会强制重新阅读并同意。
- 近黑主题色选进深色主题后点按钮无反馈 → 改为 WCAG 相对亮度自动校正（深色 L<0.28 自动提亮，浅色 L>0.78 自动压暗）。
- 圆点选中环改为 `%ACCENT_DEEP%`（随主题），hover 改为 `%ACCENT_CHIP_HOVER%`（原写死 `rgba(15,23,42,.28)`，深色主题不可见）。
- 随包附带完整第三方许可证：仓库新增 `THIRD_PARTY-NOTICES(.txt|-GPL-3.0.txt|-LGPL-3.0.txt|-LGPL-2.1.txt)`，`build-release.sh` 在 dist/ 依赖闸门后强制拷贝，缺文件则 fail。
- 官网 `privacy/terms/disclaimer` 补「环境检测默认关闭」告知；FALLBACK_VERSION 改为 3.0.0。

### 一屏保障 & 验证

- 1152×740 / 1280×820 / 1440×900 三档无横滚、无控件被压扁（`kc-ui-layout-tests` PASS，两主题 × 三档窗口）。
- 主题对比度合规（`kc-theme-contrast-tests` PASS）。

### 主题色（2026-11-16 跟进：强调色改名主题色 + 预设扩充）
- 设置页「强调色」更名为「**主题色**」（副标题、行标签、圆点注释同步；代码层内部标识、
  `settings.json` 的 `accentColor` 键、theme-pack 的强调色错误文案等开发者面不动，
  避免破坏 ThemePackTest 与已有配置）。
- 预设新增 5 个（7 → 12）：`#4F46E5` 靛蓝、`#DB2777` 玫红、`#059669` 翠绿、
  `#C026D3` 品红、`#92400E` 暖棕。白字压色全部 ≥4.7:1；过暗的暖棕在深色主题下由
  「过暗自动校正」接管，不会出现"选了跟背景融一片"。
- 生效范围不变：只影响按钮 / 进度条 / 选中态 / 焦点环；语义色不变。

### 强调色（2026-11-16 跟进：近黑强调色在深色主题下「点了像没反应」）
- 现象：深色主题选近黑 `#111827` → 主按钮 / 复选框 / 进度条与 `Bg (#0E1116)` 融成
  一片，hover / pressed 几乎没有可感知差异，选中环（按钮自身色相）在深底上消失 ——
  界面点了像没反应。
- 修复一（治本）`ThemeManager::applyAccentOverride()`：派生前先按 WCAG 相对亮度
  **自动校正**过暗 / 过亮的自定义强调色（深色主题 `L < 0.28` 自动提亮，上限 0.65；
  浅色主题 `L > 0.78` 自动压暗）。只影响按钮 / 进度条 / 选中态等派生令牌，
  用户 settings 里存的 hex 不篡改；默认强调色都在安全区，校正量为 0，行为不变。
- 修复二（圆点）设置页强调色圆点的 hover / 选中环改为全局 `%LINE2%` /
  `%ACCENT_CHIP_HOVER%` / `%ACCENT_DEEP%` 令牌（原为本地 `rgba(15,23,42,.28)` 写死色，
  深色主题下几乎不可见，反馈无从谈起）。全部芯片常显 `%LINE2%` 细环 ——
  近黑圆点在深底上不再"消失"；选中环用高对比的强调浓色，两套主题都可感知。
- 自验：probe 写 `#111827` 深底截图（主按钮可读）、contrast / layout 两条测试 PASS、
  settings.json 探针后原样恢复（SHA256 一致）。

### 一屏保障
- 1152×740 下整页不再出现滚动条（执行日志默认折叠后，右列 ≈ 快捷操作 + 就绪检查 +
  最近刷机 + 折叠日志 ≈ 630px）；左面板读数区超高时**面板内部滚动**兜底，不拖动整页。
- 对照：重排前整页必须滚动，且「执行日志」被裁在屏外、21 项读数只能看到一半。

## 2.4.0：趣味功能六件套（2026-11-14）

> 纯本地展示层，**不碰刷机协议、不联网、不弹阻塞窗**。全部默认开启（可在设置页
> 「彩蛋」卡关掉前两项）；彩虹主题藏得很深。构建与测试状态见本条文末。
> 发版说明：`docs/releases/2.4.0.md`；弹窗文案：`docs/releases/2.4.0.update.txt`。

### 1. 刷机成功庆祝（烟花 + 双音提示音）
- 新增 `ui/widgets/ConfettiOverlay`：写入 / 刷写成功后撒一把彩带粒子（约 90 片，
  重力 + 正弦摆动 + 2.6 秒渐出），粒子层 `Qt::WA_TransparentForMouseEvents` 不碰鼠标。
- 提示音 `:/sounds/chime.wav`（A5→E6，22050 Hz/16-bit）随资源编进 exe，winmm
  `PlaySound(SND_MEMORY)` 播放，不引 Qt6::Multimedia、单文件不涨依赖。
- 触发点：EDL 内嵌窗写入完成 / MTK「下载完成」/ Fastboot 写入流程结束 /
  欧加线刷完成 / 小米线刷完成 / 可视刷写写入·GPT 恢复完成。擦除、读回不撒花。
- `kc::ui::celebrateFlashSuccess(QWidget*)` 统一入口：先查 `AppSettings::flashCelebration`
  开关（默认开），再喂宠物、放彩带、播铃声。关了开关就是零开销。
- 「写入后校验」（MtkFlashPage `m_verifyInFlight` 分流）不触发庆祝 —— 校验不是写入。

### 2. 状态栏宠物「阿鲲」
- 新增 `ui/widgets/PetWidget`：状态栏最右端 64×22 自绘小团子（呼吸 / 眨眼 / 被戳蹦跳 /
  爱心飘出）。经验 `QSettings pet/xp` 累计（每次庆祝 +3，25 经验升一级），
  等级越高身体色相越彩；tooltip 显示等级 / 经验 / 距下一级。
- 开关：设置页「彩蛋」卡 →「状态栏宠物「阿鲲」」，持久化后 `applyEnabledFromSettings()`
  当场显隐，不等重启。
- 经验不进 settings.json（私有状态与工具行为配置分离），清空刷机历史不清宠物等级。

### 3. 刷机成就徽章（15 枚）
- 新增 `kc/diag/Achievements`：**确定性判定**，只吃 `FlashStats`，不落「已解锁」盘 ——
  刷机历史本身是唯一数据源，清了历史成就回滚，解释得通。
- 15 枚：初次亮剑 / 刷机十段 / 半百老匠 / 百炼成钢 / 写入狂魔 / 手气火热（5 连胜）/
  零翻车大师（10 连胜）/ 完美主义（≥10 次零失败）/ 夜猫子（0-5 点 ×3）/
  周末战神（周末 ×5）/ 机海战术（3 台设备）/ 数据清道夫（擦除 ×5）/
  XML 艺术家（×3）/ 出厂设置（×1）/ 备份达人（读回 ×5）。
- 展示：关于页新增「刷机成就」卡（`ui/widgets/AchievementBadge` 自绘徽章：
  解锁 = 强调渐变 + 白色字形，未解锁 = 灰底 + 锁 + 进度 x/N）。
  页面 `onActivated()` 时整体重算。

### 4. 刷机年度报告海报（Wrapped 风）
- 新增 `kc/diag/FlashStats`（聚合：总量 / 成功率 / 写入·擦除·XML 分类 /
  最长连胜 / 凌晨 / 周末 / 机型足迹 / 最忙的一天 / 累计耗时 / 成功率）+
  `ui/dialogs/FlashWrappedDialog`：900×1200 竖版海报，深色渐变 + 霓虹辉光，
  六宫格（总操作 / 成功率 / 写入 / 最长连胜 / 凌晨刷机 / 累计耗时），
  最爱的操作、最忙的一天、机型足迹，底部一句「刷之前，记得先备份」。
- 入口：关于页「刷机成就」卡按钮「生成刷机年度报告」→ 预览 →「保存 PNG…」/「复制成绩单」。
- 记录为空时退化成引导文案（不画空海报）。
- 🔴 数据口径说明：FlashHistory 原本**只**覆盖 EDL 内嵌窗。本版起 MTK / Fastboot /
  欧加 / 小米 / 可视刷写的**写入**（含成败）也落盘；擦除 / 读回 / GPT 操作不都落 ——
  报告底注写明「数据来自本机刷机记录」，不夸大覆盖率。

### 5. 彩蛋：连点版本号 7 次 → 霓虹彩虹（隐藏主题）
- 关于页连点 7 次（<800ms）：样式脉冲照旧 + **切到「霓虹彩虹」主题**
  （`kRainbowTokens`：近黑深紫底 + 热粉/青/薄荷霓虹，Accent `#FF4D8D`，
  Success `#3DFFB2`）；再连 7 次切回深色。
- 持久化：`appearance/theme = rainbow | dark`（顶栏 ☀/☾ 主题钮会覆盖为 light/dark）。
- 启动路径 `main.cpp` 读 `appearance/theme`；`--rainbow` CLI 探针生效。
- 没有任何 UI 入口可见它（设置页 / 命令面板都没有），唯一钥匙是上面的彩蛋。
- 存档：`EASTER_EGGS.md` 同步重写「版本号七连击」条目（并标注 Konami 段为历史文档）。

### 6. 设备体检报告（趣味雷达图海报）
- 新增 `ui/dialogs/HealthReportDialog`：设备主页 Hero 卡新增「体检报告」Ghost 按钮
  （纯本地、不发新命令、只吃本页已采集的 21 项读数）。
- 六维雷达：电量 / 补丁时鲜（安全补丁年份）/ Root 安稳度 / 存储余量（df /data）/
  引导风险（verifiedbootstate）/ 手气指数（机型名 hash，同一台设备每次一样）。
- 综合评分 + 一句话结论（≥88「老司机认证」… ≥60「小有疲态」/ 否则「多看两眼」），
  海报底注写明「趣味模型，不是安全审计」。可保存 PNG。

### 7. 登录恢复为强制 + 品牌签名（2026-11-14 追加）
- 启动恢复**阻断式登录闸门**（`main.cpp`，法务闸门之后）：未登录 → 阻断式登录窗
  挡在主界面之前，直到登陆成功或用户取消（取消 = 退出进程）；离线 / 服务器不可达
  时用本地缓存会话放行（无缓存则停在登录窗重试）；`KC_SKIP_LOGIN=1` 或 `--screenshot`
  探针跳过。覆盖 2.3.4「登录不再强制」口径。
- 设置页「退出登录」后同样回到阻断式登录窗（不再停在无登录态的主界面里）。
- 三处复用同一个 `kc::ui::runBlockingLogin()`（`ui/dialogs/LoginGate.{h,cpp}`）：
  密码 / 密钥 / 邮箱验证码 + 验证码发送 + 申诉入口，与设置页同源。
- 登录框**删除「服务器设置」**（地址改写入口 + 展开编辑区 + `serverUrlChanged` 信号）：
  服务器地址固定为内置地址，不再给用户提供改动口；
  配置文件 `KunClient.config.json` 的读取逻辑（`ClientConfig`）保留但登录框不再暴露。
- 「记住登录状态」= 记住**密码**并在登录框回填（2026-11-14 改口径，不再代表免登）；
  免登由「下次自动登录」勾单独负责（启动时本地 token 未过期直接进）。
  密码以 **DPAPI（CURRENT_USER）加密**落盘 `%LOCALAPPDATA%\KunClientState\credentials.dat`，
  只有本机当前 Windows 账号能解密，磁盘上永远没有明文；
  登录成功时写入 / 取消勾选时删除；邮箱验证码 / 密钥登录没有密码 → 不落盘。
  新模块 `kc/auth/RememberedCredentials.{h,cpp}`；
  🔴 不许改回 `login.dat` 明文字段 / `QSettings` 明文存密码（C# 2026-10-09 审计的旧教训）。
- 登录框默认勾选「记住登录状态 / 下次自动登录」；
  「记住登录状态」→ 记住密码回填；「下次自动登录」→ 启动直接进主界面。
  🔴 注意 TTL：服务端 JWT 有效期 24h（无续期端点），24h 后必须重新登录一次，
  这是服务端的安全设计，不是「记住登录失效」。

### 8. 设备主页：刷新改成常驻自动，删掉刷新按钮（2026-11-14 追加）
- Hero 卡动作区删除「立即刷新」「开启自动刷新」两个按钮：
  进页即自动检测一次 + 5 秒一轮常驻自动刷新，离页即停；
  USB 插拔去抖重探（600ms）保持不变；
- 就绪检查 / 最近刷机仍然每次进页刷新一次；
- 子树变动：`DeviceHomePage::toggleAutoRefresh()` 及 `m_autoRefreshOn` /
  `m_refreshButton` / `m_autoRefreshButton` 成员删除（Hero 区仅余「命令行 ›」「体检报告」）。
- 品牌签名：窗口标题与应用内顶栏品牌改为 `KunClient by小坤ovo`；控制台「概览 →
  个性签名」设置的签名（登录响应下发、落盘 `login.dat`）跟在后面
  （`KunClient by小坤ovo · <签名>`）；离线显示最后一次缓存签名；没登录 / 没设置
  只剩前缀、不留 dangling 分隔符；超长省略显示、完整签名挂 tooltip。
  零服务端改动（`AuthSession` 早已落盘该字段，本版只是接了显示点）。

### 9. 擦除分片修复 + 格式化磁盘（2026-11-14 追加）

> 一次实机反馈（SM6150 / 128G Micron UFS / super 10 GB）：批量擦除到第 12/86 个分区
> 就中止，报「擦除未生效：loader 回 ACK，但尾扇区数据与擦除前逐字节一致」。
> 这不是设备坏了，是**我们的 erase 没分片**。

### 9.1 大范围擦除改为分片下发（根因修复）
- 现象：`super`（start_sector 126736，2621440 扇区 = 10 GB）擦除命令 1 秒返回 ACK，
  首扇区已清零、尾扇区 2748175 逐字节原样 —— 设备只擦了前面一部分却照常回 ACK。
- 根因：`FirehoseClient::erase` 把整个范围塞进**一条** `<erase>`。设备 loader 对单条
  erase 有自己的上限，超限**不 NAK**，静默截断。整盘擦除（`eraseLun`）早就按 2 GiB
  分片，分区擦除这条路径一直没有。
- 修复：分片下沉到协议层，`kEraseSliceBytes = 2 GiB`，任何调用方（擦分区 / 格式化 /
  整盘清零）都自动获得保护。日志会写明「拆成 N 片执行」。
- **每片独立首/尾哨兵**：分片后「分区尾部」不再等于「命令尾部」，继续用整体首尾的话
  中间几片错位根本发现不了。现在每片各读首尾扇区做基线，任一片没落地立刻报错并指出
  是第几片。

### 9.2 新增「格式化磁盘（保留分区表）」
- 入口：EDL「高级功能 ▾ → 存储与分区 → 格式化磁盘（保留分区表）」。
- 语义：清空所选 LUN 的数据区，**主 GPT 与备份 GPT 原样保留**。清完设备仍能读到分区，
  可以直接重刷固件 —— 这是绝大多数「想干净重来」的人真正要的。
- 保留范围按设备实际情况算：主 GPT 取 UFS 6 扇区 / eMMC 34 扇区；备份 GPT 优先用
  GPT 头里的 `backupLba` 精确定位，读不到头就按同样大小从盘尾倒扣（宁可多留几个扇区，
  也不能把备份表擦掉，否则「分区表还在」这个前提就破了）。
- 原「擦除磁盘 LUN」改名为「**整盘清零（含分区表）**」，确认框写明清完必须先写回 GPT
  或按 XML 绝对扇区刷机 —— 两个动作的破坏半径差一整张分区表，必须让用户看清再选。

### 9.3 空盘（读不到 GPT）不再卡住「选不了文件 / 刷不了」
- 现象：设备连得上但一个 GPT 都读不到时，选完 rawprogram XML 表格仍是空的，界面停在
  「已连接，但这个 LUN 没读到分区表」，用户以为文件选不进去。
- 根因：`loadFirmwareXmlPaths` 里铺表格的条件写成了 `if (!m_connected)` —— 只在**没连
  设备**时才把 XML 计划铺进表格。空盘设备正好落在「已连接 + 没有 GPT」这条缝隙里。
- 修复：判据改成「有没有 GPT 分区」而不是「连没连上」。没有 GPT 就把 XML 计划铺进
  表格，并明确提示「空盘仍可直接刷：按 XML 的 LUN + 绝对起始扇区写入，不依赖设备分区表」。
- 顺带修掉两处会让用户觉得「点不动」的地方：XML 计划行双击选镜像现在给明确说明
  （以前静默什么都不做）；勾选态刷新不再因 `m_partitions` 为空而整个跳过。

### 9.4 测试
- `kc-edlproto-tests` 新增 `testLargeEraseSlicing`（5 GiB 必须切成 3 片、三片合起来
  恰好覆盖请求范围）与 `testSlicedEraseDetectsMiddleSlice`（**第二片的尾扇区**擦不掉
  必须被抓出来，不能被分区尾的假通过掩盖）。假设备改成按「已下发擦除区间」决定读到
  什么，分片语义才算真的被覆盖。
- `ctest`：`core-tests` / `edlproto-tests` / `funfeatures-tests` 全绿。
  **注意**：本机 `kc-edl-flash-ui-tests` / `kc-ui-layout-tests` / 依赖 `QTemporaryDir`
  的用例在本会话环境下跑不了 —— Qt 只装了 `windows` 平台插件、没有 `offscreen`，
  `QTemporaryDir` 报「拒绝访问」。这些是环境限制，不是本次改动引入的。

### 10. 就绪检查一键补齐：「下载资源包」（2026-11-16 追加）
- 用户反馈「下载资源包的问题」。实测开发机 2.4.0 构建目录跑起来：platform-tools 就绪、
  scrcpy 却显示「缺失」，卡片提示只能「去投屏页点下载 scrcpy / 重新运行安装包」——
  用户没有就地补齐的入口。两个问题一起修：
- **根因修复（假缺失）**：就绪探测只查缓存目录**直接子文件**，而云端下载解压出来的
  是 `scrcpy/scrcpy-win64-v4.1/scrcpy.exe`（顶层文件夹多嵌一层），首页探测永远落空；
  投屏页用的是带子目录递归的 `findScrcpyExe`，两口径不一致。现就绪探测统一为递归口径
  （`kc::tools::findLocalScrcpy()`：缓存 → exe/scrcpy → exe/resources/scrcpy → exe 递归）。
- **新增「下载资源包」按钮**（就绪检查卡标题行，主按钮；两个组件都齐时自动隐藏）：
  缺什么下什么 —— platform-tools（随包本地复制优先 → 云端兜底：逐文件
  `/api/v2/tools/<name>` → `/assets/tools.zip` → `/api/v2/packages/tools/file`），
  scrcpy（`/assets/scrcpy.zip` 静态包优先 → base64 JSON `/api/v2/packages/scrcpy` 兜底）。
  worker 线程执行（阻塞下载），进度写入执行日志，成功/失败走通知条；完成后**自动复查**
  并刷新药丸 / 提示，按钮隐藏。弱网下按钮显示「正在下载…」并禁用「重新检查」。
- 新增 `kc/tools/ResourcePack.{h,cpp}`：scrcpy 的「找本地 / 下载 / 解压 / 就位」与
  platform-tools 补齐收敛为一处实现；投屏页（ScreenMirrorPage）原先的私有副本
  （`findScrcpyExe` / `findLocalScrcpy` / `downloadScrcpyFromCloud` 成员函数）已删除、
  改调共享实现，行为不变。
- 新增 `--pack-check` 冒烟探针（与 `--tools-check` 同款）：缺什么补什么，stderr 输出
  tools / scrcpy 是否就位（及是否触发了下载），exit 0/2。
  **沙箱已实测**（LOCALAPPDATA 指向空目录、随包二进制剔除后）：
  `tools=1(downloaded=1) scrcpy=1(downloaded=1)`，94 秒拉完 5.1 MB + 11.3 MB，
  补齐后截图确认：两项就绪、「下载资源包」按钮自动隐藏。外部端点
  （`/assets/tools.zip` / `/assets/scrcpy.zip` / `/api/v2/tools/*` / `/api/v2/packages/*` /
  `/api/v2/app/version`）经 curl 与客户端探针双重验证在线、支持 Range。
- 已知遗留（本次未动）：`%LOCALAPPDATA%\KunClientState\cache\scrcpy\.scrcpy-cloud.zip`
  是历史上一次中断的静态包下载残留（11.3 MB），下次成功下载会覆盖并删除；cache 布局未动。

### 工程
- 工程：新增 `ui/dialogs/LoginGate.{h,cpp}`（阻断式登录窗接线层）与
  `MainShell::refreshBrandSignature()`；设置页登录 / 退出路径收编到同一 helper。
- CMake：`kc/diag/FlashStats.cpp` / `Achievements.cpp` / `ui/widgets/{ConfettiOverlay,PetWidget,AchievementBadge}.cpp` /
  `ui/dialogs/{FlashWrappedDialog,HealthReportDialog,LoginGate}.cpp` 接入主目标；
  WIN32 链 `winmm`；新测试目标 `kc-funfeatures-tests`（`tests/FunFeaturesTest.cpp`：
  year 过滤 / 分类 / 连胜 / 凌晨 / 机型指纹 / 最忙一天 / 成就解锁与边界）。
- AppSettings 新增 `flashCelebration`（默认 true）、`petEnabled`（默认 true），
  缺键老配置按默认值补齐，升级安全。
- 设置页右列插入「彩蛋」卡（两开关 + 「更深的彩蛋藏在关于页」提示），
  两项均只落各自 flag + 当场生效，不捎带刷机引擎等未保存改动。
- 版本号 2.3.7 → **2.4.0**：`node src/cpp/tools/set-version.js 2.4.0 --no-website`
  （仅 C++ 三落点；官网 `FALLBACK_VERSION` 按规范跟随「线上已发布版本」，真正发布时
  再带 `--website` 同步）。tag `v2.4.0` 未打、产物未打包上传、线上 `app_settings` 未动 ——
  本条目记录的是**本地构建验收版**，不代表线上已发布。
- 本批次已实测：`kc-funfeatures-tests` 32/32 通过、`flashhistory-tests`、
  `theme-contrast-tests`、`ui-layout-tests`（全页面布局冒烟）通过；
  离屏截图核验：关于页（成就墙）、设置页（彩蛋卡）、设备主页（体检报告入口）、
  `--rainbow` 隐藏主题，均正常渲染。其余测试套件本批次未重跑，合入前建议全量 `ctest`。

---

## 2.3.7：找回各页「主操作按钮」+ 免订阅文案统一（2026-11-13）

> 纯修订版（patch）：本批全部为 2.3.6 引入的主操作按钮消失类 bug 修复 + 文案统一。

### 1. 修复「页头移除后主操作按钮整页消失」一整类问题（本版核心）
2.3.6 按反馈把页面顶部标题栏（标题 + 主操作按钮）整体删除，但各主操作按钮**只活在
页头里** —— 删除后 `contributeHeaderActions()` 全仓无调用点，整页找不到主操作。用户
表现为「点不到写入 / 开始 / 提取」。本版把 9 个页面的主操作全部归位到各自动作区：

| 页面 | 归位按钮 | 位置 |
|---|---|---|
| MTK 刷写 | 写入 | 左卡动作行最右（与 EDL 底栏同一节奏）|
| FASTBOOT | 写入选中 | 分区表卡标题右侧 |
| 欧加线刷 | 一键刷写 | 刷写操作卡动作行最右 |
| 小米线刷 | 开始刷写 | 刷写卡动作行最右 |
| 可视刷写 | 写入 | 分区表卡标题右侧 |
| Payload | 提取选中 | 分区表卡标题右侧 |
| 批量刷机 | 开始 / 继续 | 队列卡标题右侧 |
| 设备主页 | 命令行 › | Hero 卡动作区 |

每屏仅保留一个 Primary。

### 2. MTK 刷写页其它细节
- 「读回目录」绝对路径不再乱码式换行：单行按可用宽 ElideMiddle 省略，悬停 tooltip 给完整路径；
- 分区表空态改为可操作的引导文案（连接设备并引导 DA 后「高级功能 ▾ → 读分区表」，或载入 scatter）；
- 「写入后校验」死开关（只写 QSettings、无任何代码读它）已于 2026-11-05 接通，本版未改逻辑。

### 3. EDL 刷写页（内嵌经典窗）
- 1152×740 最小窗口下不再出现横向滚动条（选项行复选框压缩 + 「保护分区」缩为「保护」，含义不变）。

### 4. 员工文案统一 + 官网控制台新功能
- 管理员 / 开发者账号的订阅显示，从「作者……」统一为「免订阅」（客户端状态栏药丸、订阅操作窗、过期提示）。
- 官网控制台：**开发者（rank 3）可管理全部用户的订阅到期时间**：「管理 › 用户」新增订阅列 + 每行「改时间」按钮（任意用户改到期：+N 天 / 设为 N 天 / 设到期日 / 永久）；「管理 › 订阅管理」新增「用户订阅查询（开发者）」卡。服务端接口 `GET|POST /api/v2/admin/subscription/user|set-period`（仅 rank 3）已于 2026-11-13 部署上线，普通用户与 rank 2 管理员不可见。

### 5. 测试与工程
- 修复 `kc-edl-flash-ui-tests` 在 2.3.6 树无法编译（守着已删除的 EDL 重设计版 API：
  `setConnectedForTest` / `onWorkerFinished` / 高级功能下拉）—— 2.3.6 之后**默认构建
  直接失败**，已改写为基于内嵌经典窗的 48 项断言；现 `ctest` **42/42** 全过；
- `kc-ui-layout-tests` 新增 `KC_UI_DUMP_WIDE=1` 排查钩子（打印把横向滚动顶出来的控件）。

### 6. 版本闸门 / 产物
`app_settings.version`=2.3.7（发版时脚本切换）；`minVersion` 保持 2.3.2。
产物：`dist/KunClient-2.3.7.exe`（UPX 单文件）+ `dist-static/KunClient-Setup-2.3.7.exe`。
发版说明：docs/releases/2.3.7.md；弹窗文案：docs/releases/2.3.7.update.txt。

---

## 2.3.6：订阅上线 + 2.3.4/2.3.5/2.3.6 三批变更首次发布（2026-11-12）

> 线上 `app/version` 至本版发布前为 2.3.3（`clientVersion`/`updateEnabled=true`；`minVersion=2.3.2`），
> 2.3.4 / 2.3.5 的改动未推送到服务器 —— 本版 = 2.3.4 + 2.3.5 + 2.3.6 变更的合并首发。

### 1. 订阅 + 爱发电支付（本版核心）
客户端 `kc/auth/MembershipService` + `kc/billing/{Entitlement,SubscriptionGate,SubscriptionService}` + `SubscriptionDialog`；
`/api/v2/subscription/*` 全链路签名 GET/POST；状态栏右下角订阅读数；服务端 2026-11 中旬已部署上线，`plans` 在线验证。

### 2. v2 API AES-256-GCM（`optional` 灰度）
`kc/net/ApiClient`：对新服务端加密、对旧服务端回退明文，老客户端兼容。

### 3. UI 全面重做（产品风）合并首发
- 2.3.4：安装包随带 adb/fastboot/scrcpy【本地随包优先】+ 登录不再强制；
- 2.3.5：下载并发 4→8 段；材质实色分层 / 每页统一「标题 + 大卡片」/ 配色 `#2563EB`；
  侧栏重组 + 64px 图标收起；Ctrl+K 命令面板；状态栏三组读数；深色主题真正生效（`--dark` 被持久化设置盖回的 bug 已修）；
  单一令牌 QSS 模板；关窗崩溃（空态回调时序）/ 设置页怪提示条 / 数字框黑三角等；布局冒烟 + 对比度测试；
- 2.3.6：页头（标题 + 主操作按钮）按反馈整体移除；日志区可折叠（刷机双进度条常驻）；设置两列网格；
  页/卡片 padding 全面收紧；命令面板迁 GlassDialog；**EDL 页按用户反馈改回改版前经典内嵌窗布局**；页面级死代码清理。

### 4. 修复汇总
关窗崩溃（FileTransfer/AppManager/DeviceHome 空态回调重入）；通知条只剩 i；数字框黑三角；
双栏页 1152/1280 宽右侧按钮裁切；MTK「写入」按钮死按钮接上（`downloadSelected` 补上 connect）；
深色主题失效；设置页保存条找不到；空态切换野指针。

### 5. 版本闸门 / 产物
`app_settings.version`=2.3.6（发版时脚本切换）；`minVersion` 保持 2.3.2；
产物：`dist/KunClient-2.3.6.exe`（UPX 单文件）+ `dist-static/KunClient-Setup-2.3.6.exe`；
发版说明：docs/releases/2.3.6.md；弹窗文案：docs/releases/2.3.6.update.txt。

---

## 2.3.5：下载并发 4 段 → 8 段 + 强制更新/登录核查（2026-11-09）

### 1. 分片下载提速到 8 段

用户反馈「下载东西太慢」。`ChunkedDownloader` 默认并发与上限统一提到 8 段
（服务端支持 Range，零改动）。同一时刻实测 kunawa.cn 上的 56 MB 安装包：

| 连接数 | 速度 | 耗时（56 MB） |
|---|---|---|
| 单连接 | 352 KB/s | ~160 s |
| 4 段 | ~1.6 MB/s | ~35 s |
| 8 段 | ~3.2 MB/s（峰值 4.1） | ~40 s 实测 / 约 18 s 理论 |

自动更新包、云端驱动、scrcpy、ADB 工具包全部走 8 段；每段长度校验，任意段失败
整体失败并清临时片。

### 2. 「登录要求强制更新」核查结论

线上 `/api/v2/app/version` 实测：`version=2.3.3`、`minVersion=2.3.2`、
`forceUpdate=false`、`updateEnabled=true`。只有低于 **2.3.2** 的旧客户端会被
服务端 426 `VERSION_TOO_OLD` 拦下并要求到官网更新 —— 这是服务端对旧版的硬闸门，
本客户端不弹强制更新；2.3.5 高于 minVersion，不会触发。

新增 `--sig-check` 探针：握手 + 向 `/api/v2/login` 发空 JSON，返回 400
「请输入用户名和密码」= 签名链路正常（实测通过）；返回 401 SIG_* 才算协议不匹配。

### 3. 其余

沿用 2.3.4：安装包随带 adb/fastboot/scrcpy、启动不强制登录、注册页移除、
三种登录可用、页面权限全放开。

---

## 2.3.4：安装包随带 adb/scrcpy + 下载提速 + 登录不再强制（2026-11-08）

本轮按用户反馈解决三件事：**别再首启等云端下载、安装包把必要文件一起带上、
把能用的功能都放出来**。

### 1. adb / fastboot / scrcpy 打进安装包

`KunClient-Setup-<ver>.exe` 的 payload 新增两棵目录树（安装根下平级）：

- `platform-tools/`：`adb.exe`、`fastboot.exe`、`AdbWinApi.dll`、`AdbWinUsbApi.dll`；
- `scrcpy/`：`scrcpy.exe`、`scrcpy-server` 与配套 DLL。

客户端相应改为**本地随包优先**：

- `PlatformToolsManager::ensureToolsExist()` 先查 `exe/platform-tools`、
  `exe/tools`、`exe/resources/...` 并复制到工具缓存，
  四个文件全部到位才算成功；云端下载只作最后兜底。
- `ScreenMirrorPage` 的就绪探测同样先查缓存 → `exe/scrcpy` → `exe/resources/scrcpy`，
  都没有才允许云端下载。

结果：装好即用，断网也能直接 ADB / 投屏；不再有「首启卡在正在获取 ADB/Fastboot」。

### 2. 云端下载提速

- 自动更新包（安装版 Setup，约 56 MB）下载从单连接 `download()` 改为
  `downloadChunked()`（HTTP/1.1 + 4 段并发 Range），实测约为原速度 4 倍；
- 驱动 / scrcpy / ADB 工具等大文件继续走已有的多段并发下载；
- `PlatformToolsManager` 的云端兜底本身也走 `ChunkedDownloader`。

### 3. 登录：不再强制、注册移除、三种方式全部可用

- 启动**不再弹登录窗**，直接进主界面；刷机 / 分区 / 备份 / 解包 / MTK /
  工具 / 投屏等离线功能不登录也能用；
- 登录改为「设置 → 账号 → 登录」的可选入口（登录后云端更新 / 云端驱动带 Bearer）；
- 登录窗的「注册」页签彻底删除（服务端注册通道关闭）；
- 保留的三种登录方式全部接通：
  密码登录、密钥（卡密）登录 `POST /api/v2/auth/key-login`、
  邮箱验证码登录 `POST /api/v2/auth/code-login`（含 `send-code` 发送按钮）。

### 4. 页面权限全部放开

- 「批量刷机」「快捷指令」不再要求订阅档位，所有用户可见可用；
- 「可视刷写」页面取消默认隐藏，导航栏直接可见；
- `SubscriptionManager::isPageAllowed()` 统一放行（仅保留函数以兼容旧调用点）。

### 5. 验证

- `ninja KunClient`（静态 Qt / MinGW）编译通过；`--tools-check` 探针验证随包
  platform-tools → 工具缓存部署成功（不联网、4 个文件全部落地）。
- 安装包实测：静默安装 85 个文件（113.4 MB 解压后），`platform-tools/` 与
  `scrcpy/` 正确落地；装好后从干净 PATH 启动、截图成功。
- `KunClient-Setup-2.3.4.exe` 体积约 62 MB（zstd-19），MD5 见构建日志。

---

## 2.3.2：原生安装包 + 云端更新对齐（2026-11-07）

本轮解决两件事：**分发方式从「7z 分卷」改成单文件安装包**，以及**让云端更新认得安装版**。

### 1. 原生单文件安装器（无 7z / 无 NSIS / 无外部工具）

新增 `src/cpp/installer/`：
- `installer_main.cpp` — Win32 安装向导 / 静默 / 卸载，**零 Qt 依赖**（干净机器双击即跑）；
- `payload_embed.{h,cpp}` — zstd 压缩的自定义容器 + zip-slip 双防线；
- `installer_pack.cpp` / `build-installer.sh` — 构建期打包编排；
- `tests/InstallerTest.cpp` — 13 组测试，含 zip-slip 逃逸、坏容器、幂等覆盖。

产物 `KunClient-Setup-<ver>.exe`：
- 装到 `%LOCALAPPDATA%\Programs\KunClient`，**免管理员权限**（HKCU）；
- 建开始菜单 / 桌面快捷方式，写卸载项；
- 卸载只删程序，**保留** `%LOCALAPPDATA%\KunClientState` 与 `%APPDATA%\KunClient`；
- 命令行：`/S` 静默、`/D=<路径>` 指定目录（必须最后）、`/UNINSTALL` 卸载。

**为什么不用 NSIS**：本机安全软件把 `makensis.exe` 写入后立即删除，物理上走不通；
**为什么不用 7z**：用户明确要求。所以安装器与容器格式都是自己写的。

### 2. 🔴 云端更新：安装版与便携版分流（本次核心修复）

**症状**：安装版用户点「检查更新」永远不会成功。

**根因有三层，缺一不可**：
1. 客户端原来只有一条路径：下载单个 exe、替换文件。安装版这样更新会留下**残缺安装**
   ——随包资源不更新、卸载项里的版本与实际不符；
2. 服务端只下发主 exe 的 `sha256`/`sig`，**安装包没有自己的签名**；
   拿 exe 的哈希去校验安装包必然失败；
3. 安装包地址的派生规则把 `-Setup` 缀在扩展名前，得到
   `KunClient-2.3.2-Setup.exe`，与实际产物 `KunClient-Setup-2.3.2.exe` 对不上，
   于是服务端读不到 `sig.json`，下发的校验字段全是空。

**修法**：
- 客户端 `UpdateService::detectInstallation()` 识别分发形态（注册表 **或**
  同目录 `uninstall.exe` 兜底），安装版下载 Setup 包并 `/S /D=<安装目录>` 静默升级；
- 服务端 `server.js` 增加 `setupUrl` / `setupSha256` / `setupSig` 三个字段，
  并把安装包加入 `downloadAllowlist()`（否则 `/assets` 403）；
- 修正安装包命名派生：`KunClient-<ver>.exe → KunClient-Setup-<ver>.exe`；
- 🔴（复测补录 2026-11-07）`SettingsPage` 的下载完成回调此前**只有** `applyUpdate()`
  一条路径 —— `applyUpdateViaSetup()` 落库了却没有调用点，安装版依旧走 exe 替换
  脚本，会把 `KunClient.exe` 换成安装器。现在按 `isInstallerEdition` 分流；
- 🔴（同上）`ApiClient::download()`（自更新下载用）此前不带 UA 头 ——
  服务端 `download_guard=ua` 档放行的是「UA 含 `KunClient/`」的请求，
  更新包会被 403。现在与 `downloadChunked` 同一组 UA；
- 🔴（同上）`UpdateService::check()` 此前**完全不消费** `verified`/
  `downloadTicket`/`ticketExpiresIn` 三个鉴权字段。现在站内直链下载会把
  未过期的票据拼成 `?t=` 附上（过期余量 10% 作废，服务端 URL 自带 `?t=` 时不覆写），
  `download_guard` 收紧到 `strict` 档的第一步；
- 🔴（同上）`ApiClient` 此前对 QNAM **没有传输超时**：连接被网络设备静默丢弃时
  reply 永不结束，握手槽位永久被占，该实例上所有云端功能挂死且无提示。
  现在 30s 无传输（收/发都算）即中止 —— 按「无传输间隔」计数，正常大文件下载
  不受影响；
- 🔴（同上）签名 path 编码口径：`QUrl::path()` 默认是**解码形态**，express 的
  `req.path` 是**线上原始形态**。纯 ASCII 路径两者一致（当前所有调用点），
  但路径带空格 / 中文 / 保留字符时必然 SIG_INVALID。改为 `path(FullyEncoded)`
  与服务端对齐，对 ASCII 路径零行为变化。

**兜底设计**：注册表写入在受限环境（沙箱/策略锁定/安全软件拦截）会返回
`ERROR_ACCESS_DENIED`。安装器改为**只告警不失败**（文件已装好却报"安装失败"
会留下半装目录），并用 `uninstall.exe` 作为安装版的可靠文件标记，
使云端更新在无注册表的情况下仍能工作。

### 3. 发版提速

`release-client.js` 新增 `--setup` 模式：上传主 exe + 安装包 + **两份独立签名**，
**不再上传 47 MB 的 .7z**。安装包缺失时硬失败，绝不静默退回旧分发方式。

### 测试与验证

- `ctest` **43/43 全过**（新增 `installer-tests`）。
- 实测：`KunClient-2.3.2-Setup` 静默安装 → 69 文件落地 → 干净 PATH 启动 → 关于页显示 2.3.2。
- 线上验收：`setupUrl` / `setupSha256` / `setupSig` 全部下发；
  下载线上安装包 sha256 与签名记录一致；客户端 `UpdateVerifier` →
  **hashOk=1 sigOk=1 ok=1**。

### 已知限制

- 安装包 56 MB（含 62 MB 资源），自动更新要下载整包。资源不变时可考虑做增量，
  当前优先保证「更新后安装完整」。
- MTK 改动仍未真机验证（本机无 MTK 设备）。

### 版本

- 2.3.1 → 2.3.2。

---

## 2.3.1：存储类型自动判定 + 修掉「一次失败即失效」（2026-11-06）

上一版留了两个尾巴（XML DA 数据帧、试读反证），这一版都收了；过程中还挖出一个
比原需求更重要的老 bug。

### 1. 存储类型：探测失败后改为「试读反证」（先 UFS 再 eMMC）

2.3.0 的实现是「探测不出来就报错，让用户手选」。现在按需求改成自动判定：

1. 用 UFS 的 USER parttype（=3）读 512 字节 LBA0；
2. 被拒再换 eMMC 的（=8）；
3. 哪个读通就是哪种存储。

UI 下拉框仍是**最高优先级**——用户手选的值不会被探测结果覆盖。

`detectStorageByRead()` 每次尝试后检查 `isUsable()`：若是帧边界失步则立即停止，
不拿一条已经坏掉的会话继续盲试。

### 2. 🔴 修掉「一次干净拒绝就毒化整条会话」（本次核心）

**这是 2.3.0 没能实现试读反证的真正原因，也是「MTK 失败一次就必须重连」的根子。**

旧实现里 `readToDevice()` 一进来就构造 `StorageTransfer(m_usable)`，析构时只要
不是完整成功就把 `m_usable` 置 false。但"失败"其实分两类：

| 情况 | 通信状态 | 正确处置 |
|---|---|---|
| DA 完整回了非 0 status 再拒绝 | **完好** | 换参数重试 |
| 读不满 / magic 不对 / 写失败 | **已失步** | 必须重连 |

旧实现把第一类也当成了第二类。更隐蔽的是：`sendParam()` **内部自己读 status**，
DA 拒绝时它返回 false，而那条路径**根本没机会**调用任何"干净拒绝"标记——
所以单纯在 `readToDevice` 里加标记是不够的。

修法：
- `sendParam()` 增加 `bool* cleanlyRejected` 出参，把「DA 回了非 0 status」与
  「写失败」区分开；
- `readToDevice()` 在 `status() != 0` 与 `sendParam` 被干净拒绝两条路径上置
  `transfer.complete = true`，不再毒化；
- 只有读不满 / magic 不对 / 写失败才真的置 `m_usable = false`。

### 3. XML DA：协议按真实格式重写 + 数据帧读写实现

**上一版的线格式是错的。** 2.3.0 认为 XML DA 是「命令 + NUL / 应答 + NUL」的纯文本流；
查证后确认：**XML DA 与 XFlash 共用同一套 12 字节包头**（magic/datatype/length 小端），
差别只在 payload——XFlash 放二进制命令字，XML DA 放 XML 文本 + 结尾 NUL。
`datatype=2` 是 DA 日志包，多 4 字节优先级，必须整段消费后跳过。

帧层：12 字节包头收发、Message 包跳过、magic 校验、按 length 精确读满、超时、取消。

命令层（`MtkXmlDa`）：
- 会话：`START` / `END` / `CLEAR` / `SET-HOST-INFO` / `HOST-SUPPORTED-COMMANDS`
- 查询：`READ-PARTITION-TABLE`（解析 `<pt><name>/<start>/<size>`）、`GET-SYS-PROPERTY`
- 拼装：固定模板 `<da><version>1.0</version><command>CMD:X</command><arg>…</arg></da>`
  + XML 转义（分区名带 `&`/`<` 会变非法 XML，DA 直接不认）

**数据帧层（本版新增）**：`readFlash()` / `writeFlash()` 实现了完整握手：

- 读：`READ-FLASH` → `CMD:UPLOAD-FILE` → `OK@0x<总长>` → 逐块读 + 逐块 ACK → `CMD:END`
- 写：`WRITE-FLASH` → `CMD:DOWNLOAD-FILE`（含 `packet_length`）→ `OK@0x<总长>`
  → 每块先 `OK@0x0` 再发数据帧 → `CMD:END` → `CMD:START`

⚠️ **数据帧不能像文本帧那样削结尾 NUL** —— 二进制镜像里的 `0x00` 是有效内容。
`readFrame()` 增加 `rawData` 模式，测试用「结尾全 `0x00` 的数据块」专门锁这条不变量。

⚠️ 仍未接进 UI / `MtkWorker`：数据流虽按公开协议实现并有用例覆盖，但**没有真机验证**，
不接入是刻意的（接错会让用户以为能用）。`storageNameForLun()` 已备好
（`EMMC-USER` / `EMMC-BOOT1/2` / `UFS-LU<n>`）。

### 测试与验证

- `ninja` 全量构建 0 失败；`ctest` **42/42 全过**。
- MTK 协议用例 **496 项断言全过**（2.3.0 时 471）。
- 新增：试读反证三路（UFS 命中 / UFS 被拒改 eMMC / 两条都拒）、
  「干净拒绝不毒化会话」、XML DA 12 字节包头逐字节断言、Message 包跳过、
  读存储逐块 ACK、写存储 `OK@0x0` 握手、数据帧 NUL 保真。

### 已知限制

- 全部 MTK 改动仍未真机验证（本机无 MTK 设备）。
- XML DA 数据帧层未接 UI，用户目前感知不到。
- LibUsb 直连仍需用户自行绑 WinUSB 驱动。

### 版本

- 2.3.0 → 2.3.1。

---

## 2.3.0：MTK 三项能力补齐（存储类型 / XML DA / LibUsb）（2026-11-05）

参考了 GeekFlashCore（gitee, AGPL-3.0）的**能力清单**来定优先级；其实现派生自
mtkclient(GPLv3) / penumbra(AGPL-3.0)，与本项目 MIT 不兼容，**未读取其代码**，
全部按公开协议事实独立实现。

### 1. 存储类型：探测失败不再猜 eMMC（P1 修复）

原先 `MtkWorker` 在 `probeStorageType()` 失败时静默 `storage = StorageType::Emmc`。
UFS 的 USER parttype=**3**、eMMC 是 **8**，猜错时 DA 干净拒绝 READ_DATA，用户只看到
「读分区表失败」——这是「MTK 读写时好时坏」的首要嫌疑。

**原计划「先试 UFS 再试 eMMC」被证伪**：
`MtkXflash.cpp` 的 `StorageTransfer` 在 `readToDevice()` **发出第一条命令之前**就构造，
析构时 `!complete` 即把 `m_usable` 置 false；而「READ_DATA 被拒」（正是猜错的表现）
走的就是这条路径。于是第二枪连字节都发不出去，还会报出误导性的「会话已失效」。
⇒ 试错法结构上不成立。

改为 `XflashSession::resolveReadStorage()` 三路决策：
- UI 已给类型 → 直接用，**零探测命令**；
- UI 未给（None）→ `probeStorageType()`（该路径不碰 StorageTransfer，失败不毒化）；
- 探测失败 → **报错并要求用户在「存储」下拉里选**，绝不再猜。

测试 `[17]` 覆盖三路；变异测试（改回猜 eMMC）会让 7 条断言失败。

### 2. XML DA 会话（骨架 + 基础命令，未接 UI）

新增 `kc/mtk/MtkXmlSession.{h,cpp}`、`MtkXmlDa.{h,cpp}`，以及
`MtkDeviceSession::xml()` / `bootDaXml()`。会话所有权与 XFlash 一致（**借用** transport，
由 BromSession 拥有）。

已实现（可确证的线格式）：命令体 + `\0`、响应读到 `\0`、整帧 `QDeadlineTimer`、
64 KiB 帧上限、取消、正文含 NUL 拒绝；`fieldValue()`（整词匹配、属性、自闭合）、
`resultOk()`（ACK / `result=OK` / `ERR!x`，**无法识别一律 false**）；
`CMD:START` / `CMD:END` / `CMD:CLEAR`。

**刻意留 TODO**：`readPartition` / `writePartition` / `getStorageInfo` 的参数编码与
数据帧结束符无法从公开资料确证，`bootDaXml` 的文本就绪握手同理。这些方法
**发零字节、返回 false**，测试专门断言「零字节」——伪造的帧在真机上表现为
「DA 不响应」，把用户引去查线材而不是查代码，比不实现更糟。

### 3. LibUsb 直连传输（带回退）

新增 `kc/mtk/MtkUsbTransport.{h,cpp}` 实现 `ITransport`；`MtkDevice` 增加并列的
`scanMtkUsbTargets()` / `findMtkUsbTarget()`（**不替换** SetupAPI 那套）；
`openBrom()` 增加默认参数 `preferUsb = true`。

回退是**默认且静默**的：未编 libusb / 枚举不到 / open 失败（驱动非 WinUSB）/
claim 失败 / 无成对 bulk 端点 / USB 通了但 BROM 握手没过 —— 任一情况只记一行日志
落到串口路径，**没有任何一条 `return nullptr`**。DA 重枚举同样二级降级。

两个刻意的取舍：
- `maxWritePacket()` 返回 EP 真值 `wMaxPacketSize`，比串口的 0x400 回退准；
- `mtkPacketDelayMs()` 的 3 ms 兼容间隔**不套用到 USB** —— 那是 usbser 丢字节的补偿，
  bulk 有包边界，套上去 512B/3ms ≈ 170 KB/s，比串口还慢，等于抹掉直连的意义。

CMake：`option(KC_MTK_USB)` + `find_path/find_library`，缺失时 `WARNING` 并降级编译；
按编译器前缀限定搜索路径（跨工具链混用 .a 会链炸）；`.dll.a` 检测触发告警
（否则运行时依赖 libusb DLL，破坏单文件分发）。只链进 `KunClient` 与
`kc-mtkproto-tests`，`kc-mtk-tests` 保持零依赖。

**已验证**：ucrt64 静态构建导入表 **0 个 libusb-1.0.dll**，116 个 libusb 符号已进 exe，
`check-package-deps.py` 判定「真单文件」。

### 4. 修复：「写入后校验」是个死开关

该复选框于 2.2.0 与 EDL 页对齐时加入，但只写 `QSettings`、**没有任何代码读它**。
勾上之后什么都不会发生 —— 用户会以为数据已核对，比没有这个开关更危险。

现已接通：写入成功后按当前勾选快照，用已有的 `readJobs` 通道逐块回读到临时目录，
与源镜像**逐字节比对**（只比源镜像实际长度，分区尾部历史数据本就不该相等）。
不一致时日志明确指出第几字节、源值、设备值。校验走 `m_verifyInFlight` 标志
分流 `jobsFinished`，不使用「一次性 connect + 槽内自删连接」的写法（自删隐患）。
「自动重启」顺延到校验结束后，且仅在校验通过时触发。

### 测试与验证

- `ninja` 全量构建 0 失败（期间多次遇到 `as.exe/cc1plus.exe CreateProcess failed`
  的瞬时故障，与代码无关；表现为同文件在其他目标能编过，并可能留下 0 字节 exe）。
- `ctest` **42/42 全过**（2.2.0 时 39 套，新增 3 套）。
- MTK 协议用例 471 通过 / 0 失败，含变异测试验证。

### 已知限制

- **三项均未在真机验证**（本机无 MTK 设备）。
- LibUsb 直连需要用户自行给设备绑 WinUSB 驱动，否则自动回退串口 —— 代码通了，
  但「更快」这个收益目前拿不到。
- XML DA 只有骨架，UI 未接线，用户目前感知不到。

### 版本

- 2.2.0 → 2.3.0（`CMakeLists.txt`、`kc/version.h`、UA 头）。

---

## 2.2.0：云端功能恢复 + MTK 页重做（2026-11-03）

两个方向：**服务器恢复在线**，把 2.0.6 离线化时砍掉的云端功能接回来；
**MTK 页重做**，修掉「无法自由读写」并让界面与 Qualcomm/EDL 页同一套结构。

### 云端功能恢复（2026-11-02）

> 2.0.6 那次是服务器**关停**导致的整体离线化，不是功能做得不好。服务器现在在线。

- **账号与登录态**（`kc/auth/AuthSession`，672 行）：登录态集中一处持有，四个消费方
  （启动闸门 / 设置页 / 云端请求 / 401 回调）不再各存一份 —— 各存必然漂，症状是
  「一会儿能用一会儿提示请重新登录」。落盘 `%LOCALAPPDATA%\KunClientState\login.dat`，
  **绝不存密码**（2026-10-09 源码审计后的决定）。`hasToken()` 与 `isLoggedIn()` 两个
  口径分开，两者都只用于 UI 决策，**不是授权依据**（授权永远在服务端，401 才权威）。
- **云端驱动页**（`ui/pages/CloudDriverPage`，650 行）：浏览 / 下载云端驱动包，
  匿名可用。解压走 `kc/tools/ZipReader`（新增，stored + deflate，复用已链的 zlib）。
- **上传日志**（`kc/diag/LogUploadService`，460 行 + `ui/dialogs/LogUploadDialog`，511 行）：
  收集 → 裁剪 → base64 → `POST /api/v2/client/logs`。设置页「诊断与日志」入口。
- **Bug 反馈**（`ui/dialogs/FeedbackDialog`，548 行）：在线提交与本机导出两条路并存。
- **环境检测上报**（`kc/security/EnvReportService`，761 行）：
  - 只做「采集 + 上报」，**处置权完全在服务端** —— 不封号 / 不踢人 / 不退出 / 不改登录态；
  - 🔴 「系统代理指向 127.0.0.1」**不等于**抓包：Clash / v2rayN / SS 全都这么干，
    线上 7 天曾有 4 个用户被误记、1 个被自动封 3 天，**全是 VPN 用户**。现在的判据是
    「必须有抓包工具进程同时在跑」；
  - 只读进程名 / 注册表代理项 / 证书 Subject，不读文件内容 / 密码 / 浏览记录 / 用户名；
  - 所有公开方法吞异常，检测失败绝不影响刷机。

### MTK 页重做（2026-11-03）

**根因不是协议，是 UI 状态机**：`connectDevice()` 先 `m_busy.fetchAndAddAcquire(1)`，
成功路径**没有任何一处** `fetchAndSubRelease(1)`（只有失败分支减了）。于是
`downloadSelected()` 开头的 `if (m_busy != 0) return;` 恒成立 ——
**连上设备之后下载 / 读回 / 擦除全部「点了没反应」**，同一处 `setBusy(true)` 还把按钮
全置灰；断开连接同样不复位。现在连接成功 / 失败 / DA 结束 / 断开 / 操作结束五条路径都复位。

新增能力：

- **读设备分区表**（不需要 scatter）：`MtkWorker::readGpt(lun, sectorSize, storageType)`
  + `gptRead` 信号；`XflashSession::probeStorageType()` 在 storageType==0 时探一次
  （非破坏性：只发查询命令、任何路径都不改 `m_usable`）。**每次调用恰好发一次 gptRead**
  —— UI 的 `setBusy(false)` 只有一次机会，不会挂死。
- **按 LUN 分组合并**：`Row::sourceKey`（`gpt:<LUN>` / `scatter`）+ `m_sources`。
  读新 LUN **只替换自己那组**，不再 `m_rows.clear()` 冲掉别人的表。
- **「来源」列 / 来源筛选**：多数据源时才出现（单源白占一列宽度），与搜索框 AND 组合。
- **「读全部 LUN」**：UFS 6 个 / eMMC 8 个逐 LUN 接力，单 LUN 失败只记警告继续。
- **独立「引导 DA」入口**：旧版 DA 只在 connect 时顺带引导一次，失败只能拔插重连。
- **界面**：换成 EDL 页那套左右卡片（左配置 + 分区表 / 右日志 + 设备信息 + 双进度条），
  分栏 3:2（不是 EDL 的 1:1 —— 左卡要容纳 7 列表格，1:1 会裁掉右侧按钮）。

顺带修掉的危险缺陷：

| 缺陷 | 后果 |
|---|---|
| 全选在过滤词**零匹配**时走进「全表」分支 | 勾上所有隐藏行 → 擦除 = 整盘清零 |
| 过滤态勾选含隐藏行但不提示 | 以为只擦了几个 |
| `stopWorker` 无视 `wait()` 返回值就 delete 运行中的 QThread | DA 引导期间关窗**必崩** |
| 发完 shutdown 立刻自标「未连接」 | SHUTDOWN 失败也谎报成功 |
| `file_name: NONE` 被当真实路径 | 「镜像缺失」永不触发，勾上必失败 |
| boot / vbmeta / recovery 被标「保护分区」 | 每次刷机弹无关确认框 → 用户学会无脑点是 |
| 「重新解析」建后从未 enable | 死按钮 |
| 断开不清外壳状态栏 | 底部常挂「已连接」绿点 |

引擎侧（`kc/mtk`，10 文件 +2234/−433）：

- DA 失败后**重试不再必须拔插**：`ensureReady` 先重新发现端口（`findMtkDevice`），
  自动重连 BROM 则日志打「已自动重连 BROM」；
- `reopenDaTransport` 不再对死通道 `return true`（旧行为是静默跑 DA2 握手 + 40×250ms 超时），
  改为确认找到带 COM 口的 DA 设备才继续，找不到按三种情形给针对性错误；
- `findMtkDevice(Disconnected)` 收敛为 **BROM 侧**口径（跳过 Da、BROM 优先于 Preloader），
  修「第二次点连接必失败」。

### 测试

- `ctest` **39/39 全过**（2.1.4 时 38 套）；新增 `kc-mtk-merge-ui-tests`。
- MTK 协议 362 用例全过，含**变异测试**验证（改坏 Boot1→Boot2 抓 2 条、放开 LUN 边界
  抓 7 条，还原后逐字节 diff 确认）。
- 新增的合并测试钉住四条不变量，并**真实抓到过一个 bug**：`refreshTable()` 里
  `applyHeaderLayout()` 排在填行之后，导致首次单源→多源时「来源」列整列空白
  （表头有、行里没有）。已把定列数提到填行前。

### 已知限制

- **MTK 改动未在真机验证**：本机无 MTK 设备，协议与枚举时序靠 MockMtkDevice + 单测。
  上真机时看日志有没有「已自动重连 BROM」—— 那是免拔插恢复生效的直接证据。
- 「读全部 LUN」实际耗时未知（每 LUN 一次 1 MiB DA 读取，慢链路可能十几秒）。
- 环境检测只在服务端处置，客户端上报的只是信号。

### 版本

- 2.1.4 → 2.2.0（`CMakeLists.txt`、`kc/version.h`、UA 头）。

---

## 2.1.4：修复读取模式失败（getstorageinfo 迟到 ACK 污染 read）（2026-11-01）

### 修复

- **「进入读取模式失败」**：Samsung UFS 首次 getstorageinfo 可能超过 8s 超时，
  迟到的旧 ACK（无 rawmode）被下一条 `<read>` 当成自己的响应 → 直接失败。
  修复：getstorageinfo 超时 20s + 失败清残留重试；transact 失败清残留；
  read/program 等待 ACK 时跳过「不带 rawmode 的 ACK」继续等本次响应。
- 新增协议回归：`tests/EdlProtocolTest.cpp` 两条用例（迟到 ACK / storageinfo 重试）。
- 版本 2.1.3 → 2.1.4。

---

## 2.1.3：修复云端更新「安装失败、回滚」（2026-11-01）

### 修复

- **云端更新安装失败**：`applyUpdate` 生成的 cmd 替换脚本里，当前 exe 路径来自
  `QCoreApplication::applicationFilePath()`（Qt 永远返回正斜杠 `E:/…`），而 cmd 内建
  `move` / `copy` 不认正斜杠 → 重试 60 次后回滚。用户侧表现为「下载、校验都成功，
  点安装后提示更新失败，已回滚」。
- 修复：脚本路径统一 `QDir::toNativeSeparators()`（OLD/NEW/脚本自身三处）。
- 回归测试：新增 `kc/update/ApplyScript.h` 纯函数 + `tests/UpdateVerifierTest.cpp`
  断言「脚本中不允许出现正斜杠 exe 路径」。
- 注意：2.0.8 ~ 2.1.2 的旧客户端自身带此 bug，无法远程修复，需手动下载一次 2.1.3；
  之后 2.1.3 → 新版本的云端更新可正常安装。
- 版本 2.1.2 → 2.1.3。

---

## 2.1.2：鸣谢名单新增 木尘（2026-11-01）

- 「关于」页鸣谢列表新增 **木尘（QQ: 1742192857）**（同时同步归档官网鸣谢列表）。
- 版本 2.1.1 → 2.1.2；其它功能无变化。

---

## 修复：分发包漏 DLL（「找不到 liblzma-5.dll」，2026-10-31）

用户反馈原话：「由于找不到 liblzma-5.dll，无法继续执行代码。重新安装程序可能解决此问题」。

**这不是代码问题，是打包问题。** 程序本体好好的，是发出去的压缩包里少了一个 DLL。

### 根因

`build-release.sh` 里有两段几乎一样的「ldd 求依赖闭包」循环，判定写法**不一致**：

| 位置 | 判定 | 结果 |
|---|---|---|
| 主程序闭包 | `ldd "$cur" \| awk '{print $3}' \| grep '\.dll$'` → 按**文件名**去 `$MINGW_BIN` 找 | 正常 |
| 插件闭包 | `awk -v b="$MINGW_BIN" '$3 ~ b"/"'` → 按**路径**比对 | **恒为空** |

路径比对失效的原因：本机 `ldd` 把 MSYS2 的 DLL 报成 `/mingw64/bin/Qt6Core.dll`
（MSYS 挂载点），而 `$MINGW_BIN` 是 `/e/msys64/mingw64/bin` —— 两者永远匹配不上。
主程序那段 2026-10-30 发 2.0.7 时已经踩过一次并改成了文件名比对，插件那段**被漏掉了**。

于是插件专属的依赖从来没被拷进 `dist/`：

- `tls/qcertonlybackend.dll` 要 `Qt6Network.dll`
- `imageformats/qjpeg.dll` 要 `libjpeg-8.dll`

`liblzma-5.dll` 是**另一条线**：它被 `KunClient.exe` 直接导入（`PayloadParser` 解
payload 的 REPLACE_XZ 用 `lzma_stream_buffer_decode`）。动态包 `dist/` 里它有，
因为主程序闭包是对的；但**离线包 `dist-offline/` 是从构建目录手工拷的**，
那一次拷贝漏了它 —— 而 `dist-offline/` 恰好是 2.0.6 离线版的发布形态。

### 为什么开发机上测不出来

开发机的 `PATH` 里有 `/e/msys64/mingw64/bin`，Windows 加载器直接就在那里找到了
`liblzma-5.dll`，双击一切正常。只有**没装 MSYS2 的用户机器**才会报缺 DLL。
`build-release.sh` 第 6 步的「脱环境实测」测的是 `dist/`（有 liblzma），
离线包是另一条手工链路，从来没进过任何自动化校验。

### 修了什么

1. **补 DLL**：`dist-offline/liblzma-5.dll`、`dist/Qt6Network.dll`、`dist/libjpeg-8.dll`
   （都从 `/e/msys64/mingw64/bin/` 取，与包内其它 DLL 同源；后两个按包内惯例过 UPX）。
2. **重打 5 个包**（旧包留在 `_stale-*` 目录里，没删）：
   - `src/cpp/KunClient-2.0.6-offline.7z` / `.zip`（45 文件，+liblzma）
   - `KunClient-2.0.6-功能补充.zip`（41 文件，+Qt6Network +libjpeg）
   - `src/cpp/dist/`、`src/cpp/dist-offline/` 两个目录包
3. **修 `build-release.sh` 插件闭包**：改用与主程序一致的「按文件名」过滤器，
   并在插件闭包后补一个「新入队项继续求到底」的循环（`libjpeg-8 → libgcc_s_seh-1` 这类）。
4. **新增闸门 `tools/check-package-deps.py`**：直接解析 PE 导入表求闭包，
   判据是「**包内有没有这个文件**」而不是「本机能不能找到」—— 后者在开发机上恒真，
   正是这次漏检的根源。接在两处：
   - `build-release.sh` 第 2 步之后（`dist/` 不完整直接 fail）
   - `build-static.sh` 产物落盘之后（单文件导入表出现任何第三方 DLL 直接 fail）
5. **为什么闸门是 Python 不是 shell**：第一版用 bash 循环调 `objdump`，
   每个依赖 fork 三四个进程，一个 45 文件的包要跑 **2~3 分钟**；
   改成直接读 PE 结构后 **0.4 秒**。接进构建脚本的检查不能让人等。

### 验证

| 项 | 结果 |
|---|---|
| `tools/check-package-deps.py` 对 5 个坏包（修复前） | 全部报缺失，退出码 1 |
| 对修复后 11 个产物（2 目录 + 5 压缩包 + 4 静态 exe） | 全部 `[OK]`，退出码 0 |
| 干净 PATH 启动（剥掉 mingw64/ucrt64/usr/bin） | `dist/`、`dist-offline/`、三个压缩包解出来的目录 **全部出图**（之前是 127 / 0xC0000135） |
| 静态单文件（2.0.7 / 2.0.8，含 UPX 版） | 导入表 50 条全为系统 DLL，**本来就是好的**，不受影响 |

### 用户侧怎么办

- **用 2.0.7 / 2.0.8 的**：不受影响，那是静态单文件，不存在缺 DLL。
- **用 2.0.6 离线包（7z/zip）的**：只补一个文件即可 ——
  下载 `https://kunawa.cn/assets/KunClient-2.0.6-offline-hotfix.zip`（**86 KB**），
  解出来的 `liblzma-5.dll` 放到 `KunClient.exe` 旁边，就这一个，补完就能启动。
  也可以重新下整个修复后的包（见下条）。
- **用 `功能补充.zip` 的**：补 `Qt6Network.dll` + `libjpeg-8.dll` 两个；
  不补的话程序能启动，但「检查更新 / TLS」和「jpg 壁纸」会静默失效。

### 线上分发（已处理）

| 项 | 状态 |
|---|---|
| 服务器上的 `assets/KunClient-2.0.6-offline.7z` | **已替换为修复版**（29,599,516 B，md5 `755f4141b728d2ece901c27f33306744`），原坏包已在服务器上留档备份 |
| 新增 `assets/KunClient-2.0.6-offline-hotfix.zip` | 86 KB，只含 `liblzma-5.dll`（md5 `d04115b9166e9df8f3f81966abedd9b9`），给已下载旧包的用户打补丁 |
| 新增 `assets/KunClient-2.0.6-offline-fixed.7z` | 与修复后的主包同内容，**用于绕开 Cloudflare 边缘缓存**（同 URL 换内容 CF 仍回旧包，`max-age=14400`） |
| 2.0.7 / 2.0.8 的 exe/7z | 未动，本来就是好的 |

> ⚠️ **Cloudflare 缓存**：`/assets/*` 带 `Cache-Control: public, max-age=14400`（4 小时）。
> 服务器上文件已经换掉、源站 md5 已核对，但 CF 边缘在 TTL 内仍会回旧包
> （实测 `cf-cache-status: HIT`，`content-length` 还是旧的 29,513,747）。
> 要么在 CF 控制台 purge 这个 URL，要么等 ≤4 小时自然过期。
> 急着要一个「立刻能用」的完整包直链：`KunClient-2.0.6-offline-fixed.7z`
> 或 `KunClient-2.0.6-offline.7z?v=2`（带 query 直接回源）。

---

## 2.0.7 — iOS 玩法六件套 + 刷机记录（2026-10-30）

用户口径：「最近苹果新的系统加了好多好玩的，你加进工具里」。六项全部是**纯本地 UI 能力**，
不联网、不依赖设备，所以做成设置页里的一张卡（「iOS 玩法」），开关当场生效。

### 1. 辅助触控悬浮球（`ui/widgets/AssistiveTouch`）

屏幕边上一个 48×48 的可拖动小白点（位置存 `QSettings` 的 `ui/assistiveTouchPos`，
换分辨率会夹回可视区）。点开是七项快捷入口：主屏 / 控制中心 / 快捷指令 / 刷机记录 /
通知中心 / 待机 / 专注。球本身半透明，按下有回弹，拖动超过阈值才算拖（点一下不会跑位）。

### 2. 通知中心（`ui/widgets/NotificationCenter`）

`NotifyCenter` 单例收一份**通知历史**（内存，最多 100 条，分 Info / Success / Warning / Error
四档，带时间戳）。右上角铃铛有红点提示未读数，点开是 420×520 的玻璃面板，可单条划掉、
可一键清空。`Toast::show` 顺手往这里推一条 —— 原来的横幅一闪就没，错过就永远错过了。

### 3. 待机模式 StandBy（`ui/widgets/StandByOverlay`）

整窗浮层：大时钟 + 日期 + 设备读数。设置页可指定「无操作 N 秒后自动进入」
（`standbyIdleSeconds`，0 = 从不自动）。点任意处、按键、拖球都会退出并重置计时；
窗口隐藏 / 最小化时不进。浮层底色压到 248/244 —— 再透一点，底下的主屏图标会透上来。

### 4. 专注模式「刷机模式」（`focusFlashMode`）

一键把界面收窄到「刷机这件事」：主屏只留刷机相关页（其它页 `PageEntry::hidden`），
悬浮球收起，`Toast` 横幅全部静音（改投通知中心）。状态持久化，重开还是专注态。

### 5. 主屏小组件（`ui/widgets/ConsoleWidgets`）

主屏顶部三张玻璃卡：设备（型号 / 链路）、最近刷机（从 `FlashHistory` 取最新一条）、
时钟（日期 + 星期）。`ConsolePage::refreshDockGlass()` 时一并刷新玻璃材质，避免
和底部 Dock 的模糊程度不一致。

### 6. 快捷指令（`kc/tools/ShortcutModel` + `ui/pages/ShortcutsPage`）

一串步骤按顺序跑：连接 / 读 GPT / 备份全部 / XML 刷机 / 校验摘要 / 重启 / 等待。
配置是一行一条的自定义文本（`名称 | 标签 | 动作:参数; …`，分隔符与 `%` 全部转义），
存在 `QSettings` 的 `shortcuts/text`，可以直接手改。**不支持分支与循环** —— 允许了就会
变成没人敢改的脚本，而它的全部价值只是「省点几下」。

- 🔴 **失败即中止**：第一个返回 false 的步骤处立刻停，`completedSteps` 就是「已经安全
  完成的步数」。刷机流程里「读 GPT 失败还继续刷」是灾难。
- 🔴 **不碰设备**：页面只 `emit requestDeviceAction()`，由外壳转交；只有校验摘要与等待
  是本地执行。所以快捷指令页可以脱离设备打开、预览执行计划。
- 单测 `kc-shortcut-tests`：动作表口径、文本往返（含分隔符 / `%` / 字面量 `%7C` 不二次解码）、
  宽容解析、校验、以及「失败即中止」与「没注入 handler 必须报错而不是假装跑完」。

### 顺带

- `--standby` / `--notification-center` / `--assistive-touch` / `--focus-mode` 四个截图探针，
  已加进通用截图探针的排除表（否则 800ms 的通用抓帧会先拍到错的那一帧）。
  `--focus-mode` 是唯一一项「靠少东西自证」的改动（其余五项都是多了一个可见的东西），
  没有探针就没法取证。
- `AppSettings` 新增六项，全部有默认值；旧 `settings.json` 缺这些键时按默认值走，升级安全。
- 单测 `kc-ios-features-tests`（18 条断言）：**设置页的开关必须当场生效**。
  主屏小组件 / 快捷指令页最初是「构造时读一次 AppSettings」，而设置页写着「改完立刻生效」——
  人眼很难发现（重启后一切正常），只有把「改设置 → 立刻查控件」写成断言才拦得住。
  其中「关掉快捷指令 → 进一次专注模式 → 退出」会让它自己冒回主屏，是这轮真实抓到的 bug。

---

## 刷机记录 / 分区表导出 / 诊断包（2026-10-29，未占版本号）

三件事同属「离线版补完」：停更后用户要自己解决问题、要能把现场发给别人，而这三个
出口原本一个都没有。

### 1. 刷机记录（`kc/diag/FlashHistory` + `ui/dialogs/FlashHistoryDialog`）

每次**写入 / 擦除 / 读取 / XML 刷机 / 整盘擦除 / GPT 读写 / 恢复出厂 / 基带备份**
完成后自动记一条：时间、操作、设备（串口 · 机型 · 序列号）、来源包、分区摘要、成败、
耗时、worker 原始消息。落盘 `%LOCALAPPDATA%\KunClientState\flash-history.jsonl`
（JSONL，一行一条，坏行跳过不连累整表），内存与文件都只留最近 500 条。

- 入口：EDL 页「高级功能 ▾ → 记录与导出 → 刷机记录」。**不连设备也能开** ——
  设备刷坏了、工具刚启动时，正是最需要回看「上次到底做了什么」的时候。
- 弹窗可导出 CSV（走 `recordsToCsv()`，含「消息」列）/ TXT（等宽对齐，直接粘聊天窗）、
  可清空；结果列按成败着色，完整原始消息挂在 tooltip。
- 🔴 只记「用户真正发起过的操作」：连接 / 断开 / 读 GPT / 读版本 / 重启不记 ——
  那些是过程，全记下来会把真正重要的刷写记录淹掉。`beginFlashOperation()` 打现场
  快照，`operationFinished()` 里**消费一次就清**，否则一次批量写入会裂成十几条。

### 2. 分区表右键菜单 + 导出

之前这张表只能看、只能双击选镜像：LUN / 起始扇区 / 扇区数全塞在每行 tooltip 里，
想抄个分区名只能截图认字。

- 右键：复制分区名 / 复制整行 / 导出 CSV / 导出 TXT（`kc::ui::GlassMenu`，与可视刷写页同族）。
- 🔴 **两种数据源都要认**：连设备读出的 GPT（`m_partitions` 有值，导出 7 列含
  LUN / 起始扇区 / 扇区数）与「选择资料」载入的 rawprogram XML（`m_partitions` 为空、
  表里是分区名 / 文件名 / 大小 / 状态，导出 4 列）。早先按 `m_partitions` 判空，
  导致载入 XML 包后右键什么都不弹、导出直接报「表是空的」。
- 导出实现：`kc/tools/TextTable`（CSV 带 UTF-8 BOM 给 Excel、RFC4180 转义；
  TXT 按显示宽度对齐，CJK 算 2 格）。

### 3. 日志导出 + 一键诊断包

- EDL 日志头新增「导出」：`LogView::toPlainText()` 一直就有，但**没有入口** ——
  用户想把这次刷写过程发给别人，只能对着两千行日志框选复制。
- 设置页「诊断与日志」新增「导出诊断包」：最近 5 天会话日志（`logs/` 子目录）+
  `system-info.txt`（版本 / Qt / 系统 / 内核 / CPU 架构 / 日志与状态目录 / 现场信息）
  打成一个 zip，打完在资源管理器里选中该文件。
- ZIP 自己写（`kc/tools/ZipWriter`，method 0 = stored，固定 1980 时间戳保证同输入同字节）：
  诊断包只有几 MB 纯文本，压缩收益极小，引 zlib / QuaZip 会拖累单文件产物体积。
  `7za t` 实测通过，中文文件名走 UTF-8 标志位不乱码。

### 验证

- 构建：`build-verify`（Release / MinGW-w64 / Ninja）**0 error**。
- 测试：20 个套件（新增 `flashhistory-tests` / `zip-tests` / `texttable-tests` /
  `flash-history-ui-tests`），除 `edlproto-tests` 外全绿；该套件失败的是
  **另一条并行改动**（`transport/SerialTransport` 的读游标重构，断言「一次 200 KiB
  填充满足两次读」），与本次功能无关，见下方「遗留」。
- 截图取证：`tmp/verify/fh-dark.png` / `fh-light.png`（记录窗双主题）、
  `partition-menu.png`（右键菜单）、`advanced-menu2.png`（下拉新分组）、
  `settings-diag-dark.png` / `settings-diag-light.png`（诊断包按钮）。
- 新增探针：`--flash-history`（灌演示记录后抓记录窗；**演示数据落在临时目录**，
  不会污染用户真实历史）、`--edl-partition-menu`（走真实 `customContextMenuRequested`
  抓右键菜单）。

### 遗留（已收口）

`src/cpp/transport/SerialTransport.{h,cpp}` / `protocol/Firehose.{h,cpp}` /
`app/EdlWorker.cpp` / `tests/EdlProtocolTest.cpp` 那一组并行改动（读游标 + 填充预算 +
RAW 吞吐日志 + Firehose 启动改「短超时试探递进」替掉固定 700ms 睡眠）已收口，
`edlproto-tests` 全绿。

---

## 二次检测：浅色主题全页面适配（2026-10-31）

用户口径「再次检测是否适配」。上一轮只修了顶栏胶囊（用户看得最明显的那处），
这次做**全量程序化审计**，不再靠肉眼。

### 方法

写了三个审计脚本（都在 `tmp/`，不进仓库）：

1. **截图对比度扫描**：18 个页面在浅色主题下逐页截图，把图切成 20×20 的格子，
   每格取「众数色 = 背景」「最暗像素 = 笔画」，算 WCAG 对比度，低于 3:1 的报出来。
   （深色主题用镜像逻辑：深色下字比底**亮**，取最亮像素当笔画 ——
   直接套浅色判据会误报 238 格。）
2. **QSS 规则覆盖差集**：把 light.qss / dark.qss 的选择器抽出来做差集，
   查「只在深色里定义的规则」——那是浅色漏适配的典型形态。
3. **QSS 全量 color 审计**：把每条 `color:` 与它可能的底（卡片白 / 窗口 / 顶栏 / 状态栏）
   逐一算对比度。

### 结论：规则没漏，是**颜色值太淡**

差集结果 **0 条**（两份 QSS 都是 315 条规则，一一对应）。
问题全在浅色主题的取值上——同一个选择器，深色用的是 #A6B2C0 这类亮色，
浅色却用了 #93A0AD 这种「看起来该很淡」的灰，压在浅底上就没了。

### 修了什么

| 位置 | 旧值 | 新值 | 对比度 |
|---|---|---|---|
| `#statusLabel`（设备:/模式:/任务:） | `#93A0AD` | `#5E6A78` | 2.35 → **4.86** |
| `#appVersion` / `#titleMeta` | `#7A8794` | `#55616F` | 3.24 → **5.57** |
| `#deviceHintLabel` | `#74818F` | `#5E6A78` | 3.51 → **4.86** |
| 状态四档 Success | `#34A06A` | `#1E7A4C` | 2.99 → **4.84** |
| 状态四档 Warning | `#C07A16` | `#8F5C06` | 3.50 → **5.21** |
| 状态四档 Danger | `#D0503F` | `#C22218` | 4.36 → **5.34** |
| 状态四档 Info | `#0A84FF` | `#1F63A8` | 3.77 → **5.61** |
| 输入框 placeholder | Qt 默认 `#8C8C8E` | `#5F6B7A` | 3.30 → **4.80** |
| 顶栏窗口按钮（最小化） | 1.35px 笔画 | 1.8px | 2.65 → **4.05** |

其中 placeholder 是**操作指引**而非可选提示：FastbootFlash 里
「选择线刷包 / 固件目录，自动匹配 boot.img 等分区镜像」告诉用户该选什么，
淡到看不清等于没写。

### 窗口按钮图标取色的真问题

`WindowButton::paintEvent` 用 `palette().color(QPalette::ButtonText)` 取色，
注释写「该色由 QSS 的 color: 驱动」——**不成立**。
QSS 里 `#windowButton` 写的是 `#5F6B7A`（4.78:1），但 `palette()` 实际给出
`#8D96A3`（2.64:1，低于非文本 3:1 门槛）。QSS 的 `color` 只影响 style 绘制，
不保证回写调色板。

修法：改用 `QStyleOptionButton` + `initStyleOption()` 取 QSS 实际生效的调色板；
并在 `ThemeManager::apply()` 里显式把主题色写进 `QPalette`（ButtonText /
WindowText / PlaceholderText），自绘控件从此有确定的值可读。

### 顺带修掉一个真实崩溃

审计时 18 页连续截图，**DeviceHome 页约 12% 概率 `exit=139`（SIGSEGV）**。
根因在 `DeviceHomePage::refreshAsync()` 的 `DetectTask::run()`：

```cpp
m_page->detect();              // ← 先解引用裸指针
DeviceHomePage* page = m_guard.data();   // ← 然后才判空
if (!page) return;
```

顺序反了。任务在全局线程池里排队，页面完全可能在轮到它之前就被销毁
（切页 / 关窗 / 探针退出），`m_page` 已是野指针。另外排队回 UI 线程的
lambda 捕获的也是裸指针，从「排队」到「执行」之间还有同样的窗口期。

修法：`DetectTask` 只持有 `QPointer`（不留裸指针成员，从结构上杜绝误用），
`run()` 第一件事就是 `m_guard.data()` 判空；回投 lambda 捕获 `QPointer`，
执行时再取一次。修后 20 次连跑 0 失败。

### 结果

- 浅色 18 页：低对比度格子 **184 → 3**（剩下 3 格经采样确认是抗锯齿边缘误报，
  该处最暗像素实为 `#5F6B7A`，达标）
- 深色 18 页：按正确判据 **3 格**，全部是 ControlCenter 的蓝色激活态卡片
  （白字 vs `#0A84FF` = 3.65:1，过非文本 3:1 门槛，且是 iOS 系统色，属正常）
- 测试：`kc-theme-contrast-tests` 从 12 条扩到 **21 条**，
  新增状态四档色 / 状态栏标签 / placeholder 的门槛断言，
  并保留「旧值必须不达标」的反证

---

## 功能补充：收尾 + 刷机辅助 + 主题包（2026-10-31）

用户口径：「12 主题包」—— 上一轮建议的第 1 组（三个半成品收尾）、第 2 组（四个新功能），
外加我原本列为「不建议」的主题包。

### 一、收尾三个半成品

上一轮我把逻辑层交给队友并行做，UI 接线只完成一半 —— 代码在、测试绿、**用户看不见**。
这轮补齐：

| 项 | 问题 | 修法 |
|---|---|---|
| **A2 预检不阻断** | `blocksFlashing` 算出来了，但没人消费 —— 选包发现坏包后照样能刷 | 新增 `ensureFirmwarePrecheckPasses()`，接在 XML 刷机入口，Error 级直接中止并列明原因 |
| **B2 批量队列** | `FlashQueue` 只有逻辑层 | 新增 `BatchFlashPage`，主屏「批量刷机」图标 |
| **B3 分区表对比** | `GptDiff` 只有逻辑层 | EDL 页「高级功能 ▾ → 分区表对比…」，拍基线 + 对比 |

🔴 A2 那条最危险：「预检报告说包是坏的，用户照样能刷」比**没有预检**更糟 ——
用户会以为已经检查过了。

### 二、刷机计划预演（dry-run）

新增 `kc/tools/FlashDryRun`，接在预检之后、真正下发之前。

不碰设备，先把「这次会写哪些扇区」摊开：

- 每条 program 条目写哪个 LUN、哪段扇区、多大；
- **哪些扇区被多条条目覆盖**（重叠 = 后写的赢，是常见事故来源）；
- 总写入量、涉及分区数、LUN 数；
- 哪些分区命中保护名单（persist / modem 这类写坏了救不回来）。

干净的计划**直接放过**（每次刷机弹一个「一切正常」是噪音）；只有重叠 / 警告 /
保护分区才弹确认，且**有重叠时默认按钮落在「取消」**上。

### 三、三个刷机辅助模块

| 模块 | 做什么 |
|---|---|
| `kc/tools/ImageProbe` | 按**魔数**识别镜像（Android sparse / boot / ext4 / 全 0 / 普通），不看扩展名；只读文件头 1.5KB |
| `kc/tools/DeviceReport` | 设备报告导出（TXT 等宽对齐 / JSON），EDL 页菜单入口。求助时不用逐项抄 |
| `kc/tools/PreflightChecks` | 刷机前检查：电量（<20% 未充电 = Error）、磁盘（<1.5× = Error）、镜像 vs 分区容量 |

镜像识别里有个细节：`suggestPartitionName()` 按文件名猜分区，**顺序有讲究** ——
`init_boot` 必须先于 `boot` 匹配，否则会被 `boot` 吃掉。

### 四、主题包

新增 `kc/config/ThemePack` + 设置页「界面设置」顶部入口。

**为什么值得做**：外观现在散在四张卡十几个滑条里，想调出顺眼的观感要来回拖，
而且**没法分享、没法备份**。主题包把整套外观收成一个文件（`.kcskin`）。

- **5 套内置预设**，风格真的不同（不是只换强调色）：
  「默认」浅色标准玻璃 /「深空」深色冷蓝高玻璃 /「暖沙」浅色琥珀低玻璃 /
  「极简」近无玻璃+中性灰+关小组件 /「浓墨」深色低透明高对比。
- **导入 / 导出**：JSON 格式，带 schema 版本号。导入校验具体到字段
  （「卡片不透明度 超出范围（0 ~ 1，实际 5）」而不是「导入失败」）。
- 选中预设会**立刻套用并回填所有滑条**，之后还能继续微调。

### 五、过程中修的问题

1. **`--theme-pack` 探针把程序挂死**。我第一版只应用主题、没自己抓图退出，
   程序一直跑到超时。改成与 `--focus-mode` 同一种探针形式（自己 grab + quit）。
2. **CNG 验不通 Node 签名**（上一轮遗留的验证缺口）已在上轮修复，这轮未复发。
3. **队友两次失败**（主题包、辅助模块）没产出任何代码，我接手自己写完。

### 验证

- 全量构建 0 错误，`ctest` **32/32 通过**（本轮新增 3 个测试目标：
  `theme-pack-tests` / `assist-tools-tests` / `flash-dryrun-tests`）
- 5 套主题包逐套截图验证：外观**确实不同**（深空是深色冷蓝、极简是无玻璃+无小组件）
- 批量刷机页截图确认渲染正常，主屏图标已出现

---

## 新功能：A 组 / B 组 / 联网与自动更新（2026-10-31）

用户口径：「AB 云端/联网功能 自动更新」——A、B 两组全做，外加我原本建议不做的
联网与自动更新。

### A 组：安全性

**A1 刷机前自动备份 GPT + 关键分区**（`kc/diag/PreFlashBackup`）

在 `写入` / `擦除` 两个入口**之前**自动把分区表与关键分区读一份到
`%LOCALAPPDATA%\KunClientState\preflash-backup\<时间戳>_<设备>\`。

- 白名单口径：**有唯一数据、且体积小**的分区 —— persist / modem / efs / nvram /
  boot / init_boot / vbmeta 等。system / userdata / super **故意不备**：
  动辄几 GB，而且丢了重刷即可，属于「有包就能修」的一类。
- 单分区上限 256 MiB，超过的跳过并在日志里说明原因。
- 每次备份写 `manifest.json`（设备 / 每个文件的大小与 sha256 / 跳过了什么）。
- 只保留最近 10 次，自动清理旧备份。
- 设置页「刷机引擎」里有开关，**默认开** —— 这功能的价值就是用户不需要记得手动备份。
- 🔴 复用现有 `backupPartitions` 流程（分片读 + 进度 + 重试），不另写一套同步读盘。

**A2 固件包完整性预检**（`kc/tools/FirmwarePrecheck`）

选包**当场**校一遍，不等点「开始刷写」才发现包是坏的。检查项：文件存在性、
0 字节、XML 声明 size 与实际大小、旁挂 `.md5` / `.sha256` 比对、关键镜像缺失。
结果只写日志、不弹框（弹窗会打断选包流程，也会把无头探针挂死）。

**A3 危险操作二次确认** —— 已有 `EraseConfirmDialog` 覆盖，本轮未改。

### B 组：效率

- **B1 一键重跑上次刷机**（`kc/tools/FlashReplay`）：EDL 页「高级功能 ▾ → 重跑上次刷机」。
  按最近一条**可重放**记录重放；先校验设备身份（按 identity 而不是 COM 口号比，
  插拔换口不算换机器）与来源包是否还在，不一致就拒绝并说明原因。
- **B2 批量刷机队列**（`kc/tools/FlashQueue`）：多设备队列状态机。
  🔴 失败项**不阻塞**后续 —— 与「快捷指令失败即中止」是**不同口径**：
  多设备批量时一台失败不该拖死整批。
- **B3 分区表对比**（`kc/tools/GptDiff`）：两份分区表差异（增 / 删 / 改），
  改动能区分「起始扇区变了 / 大小变了 / LUN 变了」。

### 联网与自动更新

**网络层**（`kc/net/ApiClient`）：v2 接口客户端，实现握手 + HMAC-SHA256 签名。
签名串 `ts\nnonce\nMETHOD\npath\nbodyHash` 与服务端 `sigGuard` 逐字对应。
包含**时钟偏差校正**（用握手返回的 serverTime 算差值）—— 本机时钟不准会直接
401 SIG_EXPIRED，这是最容易踩的坑。

**更新包校验**（`kc/update/UpdateVerifier`）：两层校验，缺一不可。

| 层 | 防什么 | 机制 |
|---|---|---|
| SHA-256 | 传输损坏 / 截断 | 服务器下发哈希，客户端算文件哈希比对 |
| ECDSA P-256 | **恶意替换** | 服务器私钥签名，客户端内置公钥验签 |

🔴 **这一层是为了修 SECURITY.md 里那条「严重」问题**（旧代码只查文件头是不是 MZ）。
没有它，自动更新等于把漏洞原样搬回来。所以顺序是「先补校验，再做更新」。

公钥用 `tools/sign-update.js` 生成（私钥在 `.keys/`，已 gitignore，**绝不进仓库**）。
客户端公钥未配置时 `verifyPackage` 会**拒绝**而不是放行（fail-closed）。

**自动更新服务**（`kc/update/UpdateService`）：检查 → 下载 → 校验 → 外部脚本替换。
- 服务器没下发 sha256/sig 时**拒绝下载**（不是降级，是拒绝）——
  下载一个无法验证的 exe 并执行，正是那条严重漏洞。
- 替换用 `cmd` 脚本：等进程退出 → 旧文件改名留作回滚 → 放新文件 → 启动 → 自删。
  Windows 上运行中的 exe 不能被覆盖，这是通用形态。
- 安装前**必须用户确认**，不静默替换。

**服务端配套**：版本接口新增 `sha256` / `sig` 字段（从 `assets/<file>.sig.json` 读），
签名由构建机离线产出，服务器上没有私钥。

### 过程中抓到的两个真 bug

1. **CNG 验不通 Node 的签名**。Node 的 `crypto.sign()` 产出 **DER** 编码，
   而 Windows CNG 的 `BCryptVerifySignature` 只吃 **P1363**（定长 r||s）。
   不转换时验签**永远失败**，报错只说「签名无效」，完全看不出是格式问题。
   加了 `derToP1363()` 转换后通过。这个 bug 若没测出来，自动更新上线后会
   100% 提示「签名无效」。
2. **签名时用错了文件名**。签名覆盖 `version\nfile\nsha256`，而 `file` 必须是
   **远端文件名**（`KunClient-2.0.7.exe`），我第一次用了本地名
   （`KunClient-2.0.7-upx.exe`），导致线上验签失败。重新按远端名签过。

### 验证

- 全量构建 0 错误，`ctest` **29/29 通过**（新增 6 个测试目标）
- 线上端到端验证：`/api/v2/app/version` 下发的 sha256 与本地包一致，
  签名用真实公钥验证**通过**
- 设置页截图确认「检查更新」与「刷机前自动备份」两个入口都在

---

## 移除：通知中心 + Toast 横幅（2026-10-31）

用户口径：「通知中心删了」，并确认「连横幅一起删」。

### 删掉的东西

| 文件 / 位置 | 处理 |
|---|---|
| `ui/widgets/NotificationCenter.{h,cpp}` | 整文件删除（524 行） |
| `ui/widgets/Toast.{h,cpp}` | 整文件删除（玻璃横幅本体） |
| `MainShell` | 顶栏铃铛按钮、通知中心面板、开合逻辑、`NotifyCenter` 订阅、外部点击收起 |
| `AppSettings` | `notificationCenter` 字段 + 读写 |
| `SettingsPage` | 「通知中心（留一份通知历史）」开关（iOS 玩法从 6 项变 5 项） |
| `AssistiveTouch` | 悬浮球菜单「通知中心」项（7 项变 6 项） |
| `main.cpp` | `--notification-center` / `--toast` 两个探针 |
| `CMakeLists.txt` | 两个控件的源文件条目 |
| 测试 | `IosFeaturesTest` 里通知中心那段断言 |

### 唯一保留的反馈：导出诊断包的结果

`Toast` 本来承载 13 处提示，其中 2 处是**操作结果**：

- `导出失败：%1`
- `诊断包已导出（N 个日志文件）`

这两条不能静默 —— 用户点「导出诊断包」后如果什么都没发生，会以为导出成功了。
改成 `QMessageBox::warning` / `information`（系统原生弹窗，不依赖任何自绘控件）。

其余 11 处（设置已保存 / 专注模式切换 / 快捷指令转交 / 彩蛋等）全部直接删掉：
它们要么是**即时生效**的操作（滑条一动界面就变，本身就是反馈），
要么是装饰性提示，删掉不影响用户理解发生了什么。

### 顺带

- 设置页「iOS 玩法」卡片底部的说明文字同步去掉「通知中心」字样。
- Konami 彩蛋的「演出」原本靠三条 Toast，现在 `triggerKonamiEgg()` 是空实现；
  序列识别逻辑保留（纯输入状态机，将来想换成别的反馈形式时入口还在）。
- `--fps-probe`（重绘帧率探针）保留 —— 它不属于通知体系，是「动画卡顿」的度量工具。

### 验证

- 全量构建 0 错误，`ctest` **23/23 通过**
- 截图确认：顶栏只剩主题钮 + 分隔线 + 窗口钮（铃铛已无）；
  设置页「iOS 玩法」5 项；悬浮球菜单 6 项；界面无 Toast 弹出

---

## 二次检测补充：壁纸明暗与主题不一致（2026-10-31）

上一节的审计跑的是「默认无壁纸」状态。实际用起来用户是**有壁纸**的
（本机设置就是一张深蓝色动漫视频壁纸），于是暴露出一类完全不同的缺陷：

> **所有「文字/图标 + 半透明玻璃」的组合，都默认了「壁纸明暗 = 主题明暗」。**

这个前提不成立。浅色主题配深色壁纸（或反过来）时，半透明底被壁纸拉走，
而前景色是按主题定的 —— 两者撞在一起，对比度直接崩到 1:1。

### 实测到的三处

| 位置 | 组合 | 修复前 | 修复后 |
|---|---|---|---|
| 主屏应用名 | 浅色主题 + 深色壁纸 | **1.00:1**（字完全消失） | 14.85:1 |
| 主屏图标 | 浅色主题 + 深色壁纸 | 1.08:1 | 11.9:1 |
| 主屏图标 | 深色主题 + 浅色壁纸 | 1.75:1 | 4.79:1 |

### 修法

1. **应用名垫半透明胶囊**（`ConsolePage`）
   原来是「深字 + 1px 白晕」，光晕太弱、且只在壁纸比字暗时才起作用。
   改成在文字底下垫一枚贴合文字的胶囊（浅色主题白 150 / 深色主题黑 118，
   圆角 = 高度一半），文字与胶囊的对比度是**确定的**，不再赌壁纸。

2. **玻璃方块提高不透明度**（`ConsolePage`）
   浅色主题 200/156/116 → **236/214/190**；
   深色主题 46/24/13 → **132/112/96**（深色改用黑玻璃而不是淡白玻璃，
   否则压浅色壁纸时方块会被照亮、白色图标消失）。
   两侧都保留了顶底梯度与顶部高光，所以还是「玻璃」而不是实心色块。

### 一个方法论教训

这轮我写的**像素审计脚本本身出过两次错**，都差点导致误判：

1. 深色主题直接套用浅色判据（「最暗像素 = 笔画」），报了 238 格 ——
   深色下字比底**亮**，判据要镜像。改成取最亮像素后降到 3 格。
2. 取「单点最暗像素」当字色，会把抗锯齿边缘算进去：
   `#4E5967` 的字被报成 2.51:1，而实测真实对比度是 **5.95:1**。
   改成取分位数后误报明显减少。

所以「审计脚本报红」不等于「界面有问题」，必须**回到像素本身复核**再改颜色。
这轮真正动手改的三处，都是先采样确认了实际值才改的。

### 最终状态（18 页 × 2 主题）

关键文字实测对比度：

| 位置 | 对比度 |
|---|---|
| 品牌名 | 7.89:1 |
| 版本号 | 7.26:1 |
| 顶栏 meta | 6.69:1 |
| 状态栏标签 | 4.52:1 |
| 主屏应用名 | 14.85:1 |
| 主屏图标（浅色） | 11.9:1 |
| 主屏图标（深色） | 4.79:1 |

全部过 WCAG AA（正文 4.5:1）或非文本 3:1 门槛。

---

## 修复：动画卡顿 + 浅色主题适配（2026-10-30）

用户口径「动画会有卡顿」「浅色主题都没适配好」。两条都是**不会报错**的问题，
只能靠度量把根因钉出来。

### 动画卡顿 —— 根因是跑马灯把整窗重绘拖起来

新增 `--fps-probe` 探针（`ui/widgets/FpsProbe`），统计主屏常驻状态下的
UpdateRequest / Paint 次数并按控件排行。实测数据：

| 场景 | UpdateRequest | Paint |
|---|---|---|
| 正常状态 | 2/s | 6/s |
| **跑马灯滚动时** | **64/s** | **918~1567/s** |

根因：`MarqueeLabel` 每 30ms 一次 `update()`，默认会让 Qt 把**整条父链**标脏
→ `MainShell::paintEvent` 整窗重绘壁纸（底色 + 4 团径向色晕 + 壁纸 + 圆角 clip）
→ 再连带所有玻璃子控件重新磨砂 + 折射。文案一长就进入滚动，于是「偶发卡顿」。

修复三处：

1. `MarqueeLabel` 改成不透明子控件（`WA_OpaquePaintEvent` + `WA_NoSystemBackground`
   + `WA_StaticContents`），paintEvent 自己铺底，Qt 不再让父控件兜底；
2. 滚动节奏 30ms/1px（33px/s）→ **50ms/2px（40px/s）**：速度更快但刷新少 40%；
3. `MainShell::paintEvent` 按 `event->rect()` 裁脏区 —— 子控件那点重绘只补它自己
   底下那一块，不再整窗重画壁纸。

效果：正常状态 **0/s**（原来 6/s，跑马灯定时器在空转），
最坏情况（强制滚动）112/s，比修复前降 88%。

### 浅色主题 —— 顶栏胶囊写死了深色玻璃

`NavPill::paintEvent` 里 `glass::paint(..., /*dark=*/true, st)` **写死 true**，
注释说「胶囊里全是白字」。但浅色 QSS 里品牌名其实是 `#12161C`（近黑）——
深字压深玻璃，品牌名和版本号几乎看不见。

修复：

1. `dark` 改为**跟随主题**（浅色 → 浅玻璃 + 深字，深色 → 深玻璃 + 白字）；
2. 顶栏次级文字加深：`shellBrandVersion` `#8E9AA7` → `#4E5A68`，
   `shellBrandMeta` `#98A2AE` → `#4E5967`。
   原值在**最深的玻璃底**（`#C8D2E0`）上只有 1.9:1 / 1.7:1；
   新值最坏情况 4.6:1、正常壁纸约 6:1，过 WCAG AA。

### 回归测试

`kc-theme-contrast-tests`（12 条断言）：钉住 MarqueeLabel 的不透明前提、
短文本不滚、以及顶栏文字的对比度门槛。其中两条专门断言
**旧值必须不达标** —— 防止有人把颜色改回去还以为已经修好。

### 探针

`--fps-probe <ms>` 量主屏常驻重绘；`KC_FORCE_MARQUEE=1` 强制跑马灯滚动
（正常窗口下文案通常不超宽，滚动根本不触发，没有这个夹具就测不到那条路径）。

---

## 发版：2.0.7（2026-10-30）

线上主包 `KunClient-2.0.7.exe`（7.89 MB，UPX + 精简 Qt 静态单文件），
MD5 `ee208acfcb4da4d19405b9ebfa8db20f`。详见 [`docs/releases/2.0.7.md`](docs/releases/2.0.7.md)。

### 版本号

2.0.6 → **2.0.7**，四处落点已同步：`kc/version.h`（含 UA 头）、
`CMakeLists.txt` 的 `project() VERSION`、`resources/app.rc` 的
FILEVERSION / PRODUCTVERSION / FileVersion 字符串。

### 线上验收

version / buildDate / downloadUrl / zipUrl / sizeText / forceUpdate 全部符合预期；
包直链 200 且 content-length 与本地逐字节一致；下载包实测启动正常。

### 发版邮件

阿里云 DirectMail（`smtpdm.aliyun.com:465`，kunclient@mail.kunawa.cn），
发给服务器上全部有效用户：**成功 80，失败 0**。
脚本 `_archive/server/send-release.js`（HTML + 纯文本双正文）。

### 发版过程修复的构建脚本 bug（长期存在，被缓存掩盖）

1. **`windres` 编不了 `app.rc`**：`export PATH="$MINGW_BIN:/usr/bin:/bin"` 把
   Windows 系统目录挤掉了，而 `windres` 用 `popen` 起外部预处理器（走 `cmd.exe`），
   找不到就报 `can't popen ...: No error`。补回 `/c/Windows/System32:/c/Windows`。
2. **依赖闭包拷入 0 个 DLL**：`ldd` 把 mingw64 的 DLL 报成 `/mingw64/bin/Qt6Core.dll`
   （MSYS 挂载点），脚本拿 `/e/msys64/mingw64/bin` 比对永远匹配不上，产物缺全部 Qt DLL、
   退出码 127。改成按**文件名**查找，并加断言 `copied > 0`。

---

## 打包与分发（2026-10-24，未占版本号）

### 安装包从 40.5MB 降到 8.1MB（−80%）

线上实际分发的 `KunClient-2.0.6.exe` 一直是 **strip 后未加壳**的原始文件（40.5MB）。
仓库里虽然一早就产出了 `-upx.exe`，但 `tools/release-client.js` 上传的是不带 `-upx` 的
那个文件 —— **加壳包做出来了，从来没发出去过**。这是「文件太大」的直接原因。

两个正交的杠杆，这轮一起用上：

| 形态 | 字节 | 相对线上 |
|---|---|---|
| 线上原样（标准 Qt，未加壳） | 42,404,864 | — |
| 标准 Qt + UPX | 13,087,232 | −69% |
| **精简 Qt（strip 后）** | **27,709,952** | −35% |
| **精简 Qt + UPX** | **8,478,720** | **−80%** |
| 精简 Qt + 7z | 7,336,763 | −83% |

- **精简 Qt**：`E:/qt6-min/6.12.0`，同版本 Qt 6.12.0，裁掉产品未用的
  OpenGL / Vulkan / OpenSSL / SQL / PrintSupport / PDF / Movie。全量 grep 确认这些特性
  在 `src/cpp` **零引用**；GIF/JPEG 解码器仍在，自定义背景不受影响。
- **加壳**：UPX `--best --lzma`。

**验证**：与标准版连拍对比，屏蔽标题栏时钟区后帧指纹**完全一致**（三组各自 6 张，
屏蔽后全部收敛到同一个指纹）；`--netcheck` / `--env-check` 输出与标准版逐字相同；
UPX `-t`、7z `t` 均通过；PE 导入表无 `Qt6*.dll` / `libstdc++-6.dll` 等，仍是真单文件。

**代价**（择一）：UPX 版每次启动多约 0.9 秒解压，且 360/火绒有误报风险；
7z 版体积最小、零误报，但要用户解压一次。

### 构建链路

- `build-static.sh` 新增 `--min-qt` / `--std-qt` / `--suffix`，默认自动探测精简 Qt；
  构建日志显著打印用的是哪套 Qt（两套体积差 35%，对不上时第一眼要能看到）。
- 修复两个会让产物「看起来发了新版、其实发的是旧包/坏包」的坑：
  1. `strip` 默认把 PE `TimeDateStamp` 写成当前时间 ⇒ 同一份源码连跑两次 md5 不同。
     改为 strip 到副本 + 固定 `SOURCE_DATE_EPOCH`，现在同源码 → 同 md5。
  2. UPX / 7z 是**直接在目标路径上写**的，中途被杀会留下几百字节的半成品。
     改为先压到临时文件 → 校验（>1MB 且 `upx -t` / `7z t` 通过）→ 再 `mv` 进 `dist-static/`。
- `release-client.js` 新增 `--packed` / `--suffix` / `--payload`，让「上传哪个包」成为显式选择；
  找不到指定的包就**硬失败**，绝不静默退回 40MB 大包。远端文件名保持不变
  （`downloadUrl` 约定、CF 缓存键、服务端 `zipUrl` 派生都依赖 `.exe` 后缀）。

> ⚠️ 单独 7z 不解决问题：`7z -m0=BCJ2` 反而更大（14.1MB vs 11.4MB），
> 字典从 64m 加到 128m 无变化；`upx --brute` / `--ultra-brute` 在 27MB 规模上
> 十几分钟不收敛。**真正的体积来自精简 Qt，不是压缩算法。**

---

## 2.0.5 — 2026-10-22

### 修复：弹窗关闭后再打开不显示

`AnimatedDialog` 退场把 `windowOpacity` 淡到 0 才 `done()`，而 `m_inPlayed` 一直是 true ——
第二次 `show()` 时 `playIn()` 进门就 return，窗口显示了但整块全透明。
17 个继承它的弹窗（FDL 流程 / 消息框 / 更新 / 下载 / 打包列表…）都是同一个毛病。
`showEvent()` 里每次显示都复位动画状态并重播入场；`playIn()` 在「动画关闭」分支也显式
把 opacity 拉回 1.0。探针 `--dialog-reopen` 覆盖「开 → 关 → 再开」。

### 新增：adb 服务（5037）接管

机器上常同时躺着好几个 `adb.exe`（别的刷机工具塞进 System32 的、Android Studio 自带的）。
adb server 是单例，谁先占住 5037 谁当服务端，后来者只能当客户端 —— 版本不同就报
`server version doesn't match`，直接连不上，设备插着也永远「未连接」。

- `PlatformToolsManager::inspectAdbServer()` 用 `GetExtendedTcpTable` 拿 5037 的监听进程
  （不解析 `netstat`：列名随系统语言变，换台机器就废），再比对是不是随包 adb。
- `takeOverAdbServer()` 只终止 `adb.exe`（可重启的守护进程，无数据损失）；
  **非 adb 程序占用端口一律跳过**，只报出占用者，不误杀。
- 设备主页检测不到时自动跑一次，30 秒冷却；结论顶到提示行，
  把「5037 被占」和「线没插好」区分开。
- 探针 `--adb-takeover`：真造冲突验证了三条路径（外来 adb / 已归我们 / 非 adb 占用）。

### 其他

- 关于页移除「关于收费」卡片（付费体系已下线，文案与实际冲突）。

> 2.0.3 / 2.0.4 的变更见仓库根目录 [`docs/releases/2.0.3.update.txt`](docs/releases/2.0.3.update.txt) / [`docs/releases/2.0.4.update.txt`](docs/releases/2.0.4.update.txt)。

## 2.0.2 — 2026-10-18

本版在 2.0.1 基础上补齐竞品（TMFTool）对齐项、把灵动岛做成可配置的页面切换器，
并按用户要求补上「卡密兑换 / 模块分级」与「刷机引擎参数」两组设置。

### 竞品功能对齐（TMFTool → KunClient）

对照 `TMFToolClient_SourceCode`（C# / .NET 4.7.2，高通 EDL 维修工具）逐项比对后，补齐
KunClient 缺的四项；其余大部分能力原本已具备，少数属厂商鉴权绕过与竞品私有云服务，
不移植（清单见本节末尾）。

**① 固件校验（MD5 / SHA-256）** — Android 工具页新增一张卡

- 单文件 / 整目录两种入口；SHA-256 / MD5 / 两者都算。
- 「生成校验文件」按 coreutils 格式写 `<hash>  <name>`，能被 `sha256sum -c` 直接吃；
  单文件写成 `<文件名>.sha256`，目录批量写 `SHA256SUMS` / `MD5SUMS`。
- 「核对校验文件」读第三方校验文件逐条比对，区分**一致 / 不一致 / 文件缺失**，
  摘要长度反推算法（32 位 = MD5，64 位 = SHA-256）。
- 摘要走 **Windows CNG**（`kc/security/Digest`），不用 `QCryptographicHash` ——
  后者会把 4.4 MB 的 OpenSSL 拖进单文件 exe（见 `Sha256.h` 顶部记录）。流式 1 MiB
  一块，几个 GB 的镜像不会吃内存。
- 纯本地计算，**不扣会员额度**、结果不上传云端（TMF 会「上传日志」到自有服务器）。

**② Fastboot A/B 槽切换** — 常用命令新增「切换A槽 / 切换B槽」

- `fastboot --set-active=a|b`，带二次确认（说明只影响下次启动、非 A/B 机型会报
  unknown command）；执行完自动重读设备读数，顶部「槽位」立刻刷新。
- 之前只读 `current-slot`、从不 `set-active` —— 想换槽只能自己去敲命令行。

**③ TWRP 卡刷包刷入** — TWRP 卡新增「刷入卡刷包」

- `adb push` 到 `/sdcard/Download` → `adb shell twrp install <包>`，由 recovery 自己
  解包执行 updater-script。与「把 zip 解开再 dd 分区」是两回事：后者会漏掉脚本里的
  挂载 / 权限修复 / 增量 patch。
- 失败时提示「请确认设备处于 TWRP」—— 在 Android 系统里跑没有 `twrp` 命令。

**④ XML 刷写「保留用户数据」** — EDL 选项行新增复选框

- 勾选后从刷写计划里摘掉 `userdata` / `metadata`（归一化名匹配，A/B 槽自动覆盖），
  等价于「刷系统但不清数据」；日志报出移除了多少条。
- 默认**关闭**：刷机默认行为是整包覆盖，静默保数据会让用户以为刷干净了。
- 过滤放在「重复目标检查」和「保护分区过滤」之前，否则日志会冒出「userdata 被写两次」
  这种不存在的警告。

**不移植的部分（附原因）**

| TMF 功能 | 不移植原因 |
|---|---|
| 小米账号 Blob 授权（`Authe` / `Mi_Auth_Qualcomm` / `ServerAuth`） | 厂商鉴权绕过 |
| `AuthFrp` / `MIErase Frp` / 强开 USB 安全 / 「激活设备方案」 | 绕过激活锁，属设备防盗机制 |
| `payload_dumper` 云解包 / 云端转译芯片引导 / 上传日志 | 绑定 TMF 自有服务器；KunClient 有自己的云端引导库 |

（原先列在这里的「卡密 + 模块分级」「COM 速率 / 线程核心 / 兼容模式」两组已按用户要求
补上，见下一节。）

测试：新增 `checksum-tests`（摘要公开向量、流式跨块一致性、校验文件格式含 `*` 二进制
标记与 CRLF、命名规则、摘要归一化）；`ctest` 12 套件全绿。

### 卡密兑换 / 模块分级 / 刷机引擎参数

上一轮标为「不移植」的两组，按用户要求补齐。

**① 设置页新增「账号与会员」卡**

- 当前账号 + 生效等级（普通 / 高级 / 特权）、会员到期读数（永久 / 剩 N 天 / 已过期）。
  到期解析复用 `MembershipService` 内部那一份 —— 服务端的「永久」是远期到期日，
  在永久账号上再叠加天数会下发成 `+010099-…` 扩展年份，Qt 的 `QDateTime` 解析必失败，
  先识别扩展年份才判得出「永久」。
- **模块权限**逐行列出（模块1 刷写与擦除 / 模块2 读取与备份 / 模块3 专项与工具），
  每行标「已包含」或「未开通（需单独开通）」。模块目录随 `/api/v2/app/limits` 下发，
  拿不到时显示「尚未同步」而**不是**把功能锁死（fail-open）。
- **卡密兑换**：输入框 + 兑换按钮（回车同效），走 `POST /api/v2/auth/redeem`。
  失败文案优先用服务端原文 —— 「卡密不存在 / 已被使用 / 已绑定其他账号 / 已停用 /
  属于登录卡密无法兑换」这些分支服务端都有中文说明，本地再拼一遍只会对不上号。
  成功后按服务端回的**新 entitlement** 刷新等级与到期，并重拉一次模块目录；
  不在本地「+N 天」去猜（永久会员会溢出）。
- 兑换全程在 worker 线程：`HttpClient` 是同步阻塞的，`setUser()` 内部还要再拉一次
  `/api/v2/app/limits`，两步都不能碰 GUI 线程。

**② 设置页新增「刷机引擎」卡**

- **COM 速率** 115200 / 230400 / 460800 / 921600 —— 只对 MTK（BROM 串口）生效，
  高通 EDL 走 USB bulk，波特率无意义（这一点在卡内说明里写明，避免误以为能提速 EDL）。
- **线程核心** 0 = 自动（`QThread::idealThreadCount`，最少 2），改完**立刻**
  `QThreadPool::setMaxThreadCount()`，不用重启；只设上限不设下限，用户选 1 就真的串行。
- **兼容模式** —— 牺牲速度换容错：EDL 每次 `program` 的分片从 64 MB 收到 8 MB
  （每片一次 XML 往返 + ACK，劣质线材 / 老 programmer 下不容易断流），
  MTK 每个传输包之间插 3 ms 间隔（老 BROM 处理不过来会丢包）。
- 三项都在**下一次连接设备**时生效，不做运行时热切换（波特率要重新握手）。

测试：`kc-edlproto-tests` / `kc-mtkproto-tests` 补链 `AppSettings.cpp` +
`AppStatePaths.cpp`（分片大小与波特率改成读配置后，这两个测试目标出现 undefined reference）。

### 灵动岛：可玩性 + 个性化

原来的灵动岛只有「折叠一句话 / 展开一屏读数」，能做的事太少、也调不动。这一轮把它做成
**真正的页面切换器 + 可配置浮层**。

**可玩性**

- **折叠态左右拖动切页**：横向拖过 8px 进入跟手，两端浮出 ‹ / ›，松手位移过 30px 就
  切到上一页 / 下一页（到头绕回）。不用点开面板也能翻页。
- **展开态四段式**：标题行（状态点 + 一句话）→ 搜索行 → 快捷动作条 → 页面卡片网格
  → 设备读数条（芯片 / 模式 / 任务 / 进度一条读完）。
- **全局搜索跳转**：面板顶上是真 `QLineEdit`，输入即过滤页面卡片（名字和 key 都匹配），
  面板高度按结果行数收缩；回车直接进第一张，Esc 两级退出（先清空再收起）。
  一条都没命中时在胶囊上闪一句「没有匹配的页面」。
- **快捷操作条**：截图（整窗截图进剪贴板）/ 主屏 / 控制中心 / 设置，四个胶囊一字排开。
  截图会先等面板收回去再抓，抓完在胶囊上闪「截图已复制到剪贴板」。
- **设备实时读数**：读数条与底部状态栏同一份 `ShellStatus` 快照，任务跑起来就有百分比。

**个性化**（设置页新增「灵动岛」卡，全部**即时生效**）

| 项 | 取值 |
| --- | --- |
| 外观配色 | 纯黑（默认）/ 品牌蓝 / 深色玻璃 |
| 展开圆角 | 10–40px |
| 折叠态显示 | 自动（进度 > 连接 > 设备 > 就绪）/ 设备名 / 当前页面名 / 时间 |
| 显示方式 | 常驻 / 悬停才浮现（缩成 34×5 短横）/ 完全隐藏 |
| 面板列数 | 4 / 6 / 8 |
| 展开压暗背景 | 开（默认）/ 关 |
| 动效精简 | 关（默认）/ 开（去掉卡片错峰淡入，展开 340 → 180ms） |

七项默认值都等于改造前的外观，老用户升级后观感不变。

### 登录框

- **用户名不再被整段选中**：登录框回填「记住的用户名 / 密码」后，窗口激活时 Qt 会把焦点
  交给第一个可聚焦控件，这条路径会**整段选中**文本（用户看到的是蓝底高亮）。新增
  `QuietLineEdit`：非鼠标原因获得焦点时 `deselect()` + 光标置尾，鼠标点击仍然照常定位。

### 登录速度

两段一起改：冷启动 → 登录框可用，以及点登录 → 进主界面。

- **HTTP 连接池**：`kc::HttpClient` 原来每个实例 `new QNetworkAccessManager`、析构时 delete，
  于是**每个请求都是新连接**，重走 DNS + TCP + TLS。实测握手端点单次 1.0–2.7 s
  （其中 TLS 0.39–1.39 s、服务端处理约 0.6 s）；同一条 curl 会话的第二个请求只要 0.45 s。
  改为**每线程共享一个 QNAM**（`thread_local`，进程级不释放），登录 POST 从 2687 ms 降到 612 ms。
- **登录框预热签名会话**：登录窗构造时在后台线程先跑一次 `/api/v2/client/handshake`，
  把这次独立往返藏进用户输密码的时间里。
- **组件已缓存时不弹预载窗**：新增 `StartupPreloadDialog::everythingCached()`（纯文件系统检查，
  口径与 `start()` 逐步一致），全部命中就跳过，省掉 600 ms 固定停留。
- **EDL 内嵌窗延迟构造**：`EdlFlashPage` 构造期只放占位条（「正在准备 EDL 引擎…」），
  真正的 `MainWindow` 在首次 `showEvent` / `onActivated` 时才建。
  冷启动省约 2.2 s，代价是第一次进 EDL 页多等一次构造（期间有占位提示）。

冷启动「主界面已显示」实测 3275 ms → 2389–2702 ms。剩余大头是 Qt 首次
`QTableWidget` 的一次性全局初始化（~1.1–1.35 s，`QT_ACCESSIBILITY=0` 只能削掉一半），
属于框架固定成本，不再追。

### 配套：服务端控制台 / 官网 / 邮件模板视觉重做

桌面端之外的配套改动，一并记录以便回溯（三处统一到同一套令牌：
强调色 `#7ab8f3`、圆角 6 / 10 / 14、双层阴影、**主操作实心**）。

- **邮件**：验证码 / 登录通知 / 版本更新 / 用户反馈 / 环境告警五类全部重写，
  改为「品牌行 + 文档卡 + 信息表 + 实心主按钮」；客户端不认 CSS 变量的限制下全部内联。
- **Web 控制台**：令牌与组件按 v4 重绘；登录卡主按钮改实心；
  卡片 hover 不再位移；页面入场去掉 blur 滤镜并给错峰索引封顶（管理页 13 张卡原本要 1.4 s 才稳定）。
- **官网**：首屏标题 95px → 66px、主按钮改实心；修掉接缝带的一处**白带 bug**
  （mask 挂在容器上，淡出后露出 body 浅色底）；圆环背面卡片透明度 0.3 → 0.45；
  mockup 卡片底部按钮改 2 列网格。

### 配套 v5：官网与控制台改为「明亮极简」

v4 的两截拼色（上半深空夜色 + 下半淡蓝天地面）在宽屏上像两个站点拼在一起。这一轮
整体换向：**白纸 + 黑字 + 一张深色产品图**，深色只留给产品截图本身。

**官网（`website/`）**

- `globals.css` 整份重写（2235 → 约 1500 行）：令牌换成纯白 `#fff` / 分区灰 `#f5f5f7` /
  字色 `#1d1d1f`，强调色 `#0071e3`，圆角 10 / 14 / 20 / 980。
- 首屏改**居中中轴**：胶囊 → 超大标题 → 副标 → 双 CTA → 三块深色窗口切片（`Deck3D` 保留，
  成为白底上唯一的深色锚点）。去掉 `ParticleField` 与整层遮罩。
- 能力速览从深色 3D 圆环（`OrbitCaps`）改为 **3×2 极简格**，数据仍取 `ORBIT_CHIPS`。
- 使用流程去掉 `WireGrid` 网格底、页脚去掉 `SolidWire`、法务页去掉 `LegalScene` 深色背景；
  首页三条 `SceneBridge` 接缝带整体删除 —— 接缝本身就是「两截」的来源。
- 补齐原样式表里缺失的 `.mb-table` / `.legal-*` 全套，响应式重排为 1080 / 960 / 640 三档。
- 保留 `.night / .sec-night` 一份深色令牌映射作兼容壳，防止遗留用法变成深底深字。

**Web 控制台（`server/console/index.html`，仍是单文件）**

- 令牌与官网同源（纯白 / `#f5f5f7` / `#0071e3`）。原强调色 `#7ab8f3` 做填充时对比度只有
  2.1:1，登录按钮上的字几乎糊在底里；`#0071e3` 是 4.6:1。
- 登录页从「单张 400px 居中卡」改成**左右分栏**：左栏品牌 + 一句话 + 三条事实，右栏表单；
  ≤900px 整栏隐藏，退回单卡，不给手机端加负担。
- 页内二级分组（账号设置 / 管理）从通栏下划线 tab 改成**分段控件**（淡灰轨道 + 白色滑块）。
- 表格行内操作去掉三色描边小胶囊（密钥表一列里红蓝红三块比数据还抢眼），改文字按钮，
  保留语义色、hover 才出底。
- 深色主题把底色拆成三档（外壳 `#0b0b0d` / 内容 `#131316` / 卡片 `#1f1f24`）：
  原来 `#17171a` 与 `#1a1a1e` 只差 3 个色阶，卡片浮不起来；顺带补上漏定义的 `--line-2`，
  否则深色下表格分隔线仍是浅色 `#f0f0f3`。
- 修「官网展示口径」三选一：`renderSiteStage()` 的约定是「选中 = 不带 `.ghost`」，
  但 `.btn` 在 v5 里是白底细边 —— 选中的那个反而最不起眼。现在选中的填品牌蓝。
- 公告卡左侧 4px 直条压在 20px 圆角卡上会露出直角缺口，改成 inset 圆头竖条 + 淡蓝渐隐底。

验证：官网 `npm run build` 通过（内容寻址改名 11 个 chunk、改写 28 个引用文件），
1440 / 492 两档抓图无横向溢出（实测 `scrollWidth 483 < innerWidth 492`）；
控制台浅色 / 深色两套各抓登录页与概览 / 密钥 / 会员 / 账号 / 管理五页。

### 云端引导库：条目直接罗列进「芯片 / 引导程序」下拉

用户口径迭代了三轮，最终定稿：「放在官方那个选择框下面，可以选择罗列出来」。

- 第一版是点「云端引导…」`exec()` 一个 720×540 的**模态窗** —— 挡住整个刷机界面，
  而挑引导时恰恰需要看着串口 / 芯片 / 分区表。
- 第二版改成芯片行下方的**内联面板** —— 用户仍否掉：面板会挤走分区表，
  而且多出一层「先展开再挑」的操作。
- **定稿**：索引里的每一款**直接列进那个下拉框**，就在「官方高通骁龙芯片
  （Qualcomm EDL）」下面 —— 展开即见，选中即下载，下完自动回填引导程序框。
  - 一条分界行 `──── 云端引导库（N 款，选中即下载）────`；
  - 按品牌分组（`· LG（10）·` 这种标题行），机型行缩进两格。249 款平铺在
    22 行的下拉里滚起来找不到北，分组标题是最省事的定位锚；
  - 分界行与品牌标题用 `QStandardItemModel` 去掉 `ItemIsSelectable` /
    `ItemIsEnabled`，点它们不会触发下载（`itemData` 为空 = 非动作项）；
  - 选完立刻把下拉复位回「官方高通骁龙芯片」—— 选条目是**动作**，不是持久选择。
    🔴 用 `activated`（只响应用户操作）而非 `currentIndexChanged`，后者会被
    `setCurrentIndex(0)` 复位再次触发，形成死循环。
  - 已下载过的直接用缓存（同一款常用引导会反复选）；失败删半截文件，
    避免下次误判「已缓存」。OPLUS 的 `.digest` / `.sig` 伴生下载照旧。
  - 行高压到 24px（一屏 22 行，原来 42px 只放得下 17 行）。🔴 这个只能靠
    `CompactRowDelegate` 的 `sizeHint` 定死：QSS 的 `min-height` 是**下限**，
    Windows 11 样式自算的 42px 比它大，写多少都等于没写（实测无效）。
  - 索引里混着同目录的说明文档（努比亚那组有 `.md` 型号对照表、`.csv` 表格、
    一条 63 字节纯文本），`kc::cloud::loadersOnly()` 先滤掉 —— 否则下拉里会混进
    「A0_查询入网型号机型/…」这种根本不是引导程序的条目。
  - 显示名用 `displayText()` 压成 `SDM845 · 2_硬解机用`（去掉满屏重复的
    `DevprgProgrammer` 前缀与扩展名），完整 `name` 进 tooltip。
- 条目模型抽到 `kc/cloud/CloudLoaderIndex`（只依赖 QtCore）：下拉、独立选择器
  对话框、单测共用一份 `LoaderItem` + `parseIndex`，不会两处口径漂移。
- 索引在 EDL 窗**第一次真正显示**时异步拉一次（`showEvent` → `singleShot(0)`，
  不占构造函数耗时）；失败只记一行日志并保留本地选文件的能力，下次进页面再试。
  - 🔴 不放构造函数：单测（`EdlMaintenanceUiTest`）会直接 `swt::edl::MainWindow w;`
    建窗但从不 `show()`，构造函数里发请求等于让测试也去联网。
  - 🔴 请求本身走 **UI 线程上的异步 QNAM**，不用「线程池 + 阻塞 `HttpClient`」。
    后者在退出路径上会**卡死进程**：worker 线程里套着 `QEventLoop` 等 reply，
    窗口已经关了、请求还在飞，`QThreadPool` 全局实例析构要等它收尾 ——
    实测 `--page EdlFlash --screenshot` 必现（抓图在 800ms、请求还没回来就 quit），
    占满一个核跑几分钟都不退出。异步版把 nam 挂成窗口子对象，窗口一析构 reply
    跟着没，finished 也连在窗口上，不再有「请求活着、窗口没了」的中间态。
    同一个原因让 `maintenance-ui-tests` 从 93s 涨到 11 分钟跑不完，修好后 12 套
    测试总共 24s。
- 探针 `--cloud-panel` 改为展开这个下拉（默认收起，不展开拍不到）。

### EDL 日志降噪

用户口径：「edl 日志有点杂」。三处下手，**信息一条没删**，只是分了层：

- **握手细节降到「详细」档**：`串口配置：115200 8N1`、`串口重连参数`、
  `状态检测：设备处于 Sahara 模式`、`Sahara 交接`、`Sahara 自动切换候选 Programmer`、
  `Firehose 存储尚未就绪`、`LUN 0 容量已由 getstorageinfo 解析`、`解析 boot 版本信息…`、
  `Patch：patch0.xml`、super 子镜像逐段、`写入 super metadata` 等十几类内部过程行，
  常规档不再显示。一次连接从十几行压到 3~4 行（引擎就绪 / 扫描结果 / 设备信息 / 通道完成），
  详细档仍是一字不少（`Debug` 按钮或控制中心「日志详细」）。
- **操作行一行化**：`刷写 boot（1/12，LUN 0）....` 收尾时不再**另起一行**写
  `刷写 boot  OK (0.8s)`，而是把行尾的 `....` 就地换成 `OK (0.8s)` ——
  12 个分区的刷写从 24 行降到 12 行。跨线程的收尾请求走 `m_pendingOpStatus`
  队列，由 `flush()` 在 UI 线程补到文档上（`QTextDocument` 不能跨线程碰）。
  行还在待渲染队列里时直接改那一行，不补两次。
- **分级补全**：`开始刷写：N 个 XML，M 个条目` 变成区段标题（居中带横线），
  `XML 刷机完成` / `批量写入完成` / `批量擦除完成` 变成收尾统计（右对齐），
  「跳过 / 未确认 / 不完整 / 【注意】」升成警告色 —— 保护分区被跳过、启动分区
  设置没被确认这些「需要看见但不算失败」的行，原来是灰字混在正常行里。
- 删掉一处重复：`plan.warnings`（如「混选重复目标」）在选包时已经逐条报过，
  引擎开始刷写时不再复述一遍。
- 开屏文案压成一行并调序：`EDL 引擎就绪 · 请选择 9008 串口与 Firehose 引导程序`
  先于串口扫描出现（原来第一行永远是「扫描完成…」，看着像先扫串口才发现引擎在）。

### 投屏页：重排（用户口径「投屏用户使用不舒服」）

四张卡的功能划分不变，改的是每张卡内部的排布 —— 原来是把控件「能塞一行就塞一行」。

- **参数行不再被拉成空白框**：分辨率 / 比特率 / 帧率原来是「标签 + 下拉」三组水平
  平铺，下拉统一 `addWidget(combo, 1)` 拉满剩余宽度，1280 宽下每个下拉都变成
  ~350px 的空白条。现在三项各自 150~220px 自然宽度、靠左排，剩余宽度交给末尾
  空列吃掉；上面补一行「画质」小标题、复选框那行补「行为」小标题，两组语义分开。
- **控制卡拆成两行**：原来「USB 投屏 / 无线投屏 / 关闭镜像 / 设备IP / 连接」
  五个控件挤一行，无线 IP 被推到最右端和主按钮割裂，看不出「连接」是给谁用的。
  现在第一行只放三个操作按钮，第二行「无线连接 [IP 输入框] [连接] + 用法提示」成组。
- **scrcpy 路径不再铺满状态行**：原来把 `C:/Users/…/scrcpy.exe` 60+ 字符直接写进
  标签，整行被挤变形。现在状态行只留「已就绪 / 不可用」，完整路径进 tooltip；
  就绪后「下载 scrcpy」按钮隐藏（常态只剩两个读数），失败时变「重试下载」。
- **状态值按状态着色**：运行中 / 已就绪绿、启动失败红（复用外壳状态栏那套
  `statusValue[linkState]` 口径），扫一眼就知道在跑没在跑。
- **无线 IP 改为占位提示**：默认值原来预填 `192.168.`，看着像已经填好了；改成
  `设备 IP，如 192.168.1.20` 的 placeholder + 清空按钮。
- **快捷操作分组留白**：「截图 / 录屏 / 全屏」与「息屏投屏 / 返回 / Home / 最近任务」
  之间插一段间距 —— 七个同款按钮平铺成一条，扫视时找不到分界。
- **无线投屏先校验 IP**：IP 空着点「无线投屏」原来是**静默投错设备** ——
  `buildScrcpyArgs` 在 wifi 分支里「ip 为空就不加 `-s`」，scrcpy 于是退回去抓
  **第一台 USB 设备**，用户以为在无线投屏，实际投的是插着线的那台。现在先提示
  「请先填写设备 IP」并把焦点挪到输入框。

### EDL 高级功能：独立弹窗 → 页签条上的下拉选择框

用户口径：「把 edl 界面高级功能改成下拉式的选择框，点完这种独立弹窗的按钮后面
就有页面挡住不显示」。

- 原来点「高级功能 ›」弹一个 620 宽的无边框 **application-modal** 窗，窗里再摆七个
  按钮。点其中任何一个（恢复出厂 / 备份基带 / GPT 读写…），确认框挂在**内嵌 EDL 窗**
  上，而上面还压着那层模态弹窗 —— 确认框出在后面，被页面和弹窗一起挡住，
  用户看到的就是「点了没反应」。
- 现在入口是页签条右侧的下拉框 `#advancedCombo`：**选中即执行**，中间少一层模态窗，
  确认框直接挂在外壳窗口上，不会再被挡。
- 条目按「数据维护 / 存储与分区」两组分界（分界行不可选）；七项动作挂 `itemData`
  动作 id，选完立刻复位回占位项「高级功能 ▾」—— 选动作是动作，不是持久选择，
  与「芯片 / 引导程序」下拉同一口径。🔴 复位必须挂在 `activated` 上而不是
  `currentIndexChanged`，后者会被复位动作再触发一次，形成死循环。
- LUN 选择（擦除磁盘 / GPT 读写要用）从弹窗搬到同一行：`#lunCombo` 6 档、默认 LUN 0。
- 未连接时**逐项置灰**而不是整框禁用 —— 还能展开看一眼有哪些工具，灰条目不响应选中；
  依赖分区表的三项（恢复出厂 / 强开 OEM 解锁 / 备份基带）再等分区表就绪。
- 行高 28px 走 `CompactRowDelegate`（QSS `min-height` 压不动 Win11 样式自算的 42px，
  同「芯片 / 引导程序」下拉那个坑）。
- 顺带删掉 `buildAdvancedBody` / `openAdvancedTools` / `m_advancedDialog` 整套弹窗代码；
  `EdlMaintenanceUiTest` 改为断言下拉条目、分组与置灰状态，并新增一条
  「旧弹窗必须不存在」的回归断言。

### 修复

- **云端驱动无法下载**（2026-10-18 反馈）：服务端下发的 `url` 是 `/assets/drivers/…`
  （带前导斜杠），`ClientConfig::ServerUrl()` 是 `https://kunawa.cn`（不带尾斜杠），
  直接 `base + "/" + url` 拼出 `https://kunawa.cn//assets/…` —— **nginx 对双斜杠返回
  404**（实测单斜杠 206 / 双斜杠 404），客户端于是报「下载失败：服务器返回 404」。
  现在拼接前先归一化两侧斜杠；顺带修掉 zip 解压回落分支里的单引号转义
  （从 C# 移植时把 `''` 写成了字符 `'2'`，路径含 `'` 会拼坏命令）。
- **有些报错弹窗不显示**：
  - 云端引导的 `pick()` 原来只在「已选中机型」时回传错误 —— **索引根本没拉到**
    （断网 / 服务端 500）时用户点取消，调用方拿到空 error，于是什么都不弹。
    改为由 `loadIndex` / `downloadSelected` 统一写 `m_lastError`，取消时一律带回。
  - 同一处的行号错位：表格渲染的是**过滤后**的视图，`confirm()` 却用行号去索引
    `m_all` —— 品牌/关键词一筛选就会下错机型。改为按视图取。
  - 页面通知条（`NotificationBar`）原来走 `Motion::reveal`，内部会 `move()`；
    而它是**布局管辖**的控件，布局下一次重排就把位置推回去 —— 淡入生效、位移被吃掉，
    中途还闪一下错位。改用纯透明度的 `fadeIn` / `fadeOut`（项目红线）。
- **卡密兑换 / 模块分级「客户端看不到」**（2026-10-18 反馈）：
  - 「账号与会员」卡原来排在设置页**第五张**（背景 / 界面 / 灵动岛 / 刷机引擎之后），
    而设置页内容比窗口高一大截 —— 不滚到底根本看不见。已移到**第一张**。
  - 模块目录此前只在登录时（`setUser → refreshLimits`）拉过一次，未登录或离线启动
    进设置页永远是「模块信息尚未同步」。现在进页面会按需拉一次
    `/api/v2/app/limits`（公开接口，不需要登录态），失败显示
    「未能获取模块信息（检查网络后重新进入本页）」而不是一直挂着「正在获取…」。
  - 未登录时「已包含 / 未开通」是按普通用户口径算的，加了一行明示，避免误以为全都开通了。
- **EDL 日志改成 TMF 风格**（`Start Write boot.... → OK`）：
  - 刷写 / 读取 / 擦除 / XML 条目四条路径都改成**操作行**：先起一行
    `刷写 boot（1/12，LUN 0）....`，完成后另起一行 `刷写 boot  OK (1.4s)`，
    失败补 `Error`（红）。原来是「写完才打一行」，中途卡住时看不出在写哪个分区。
  - XML 条目那条用 RAII 守卫（`OperationScope`）收尾：那条循环里有十几处失败
    `return`，手写配对漏一处就会留下一条永远停在「....」的日志行。
  - 🔴 顺带修掉一个一直存在的渲染缺陷：`beginOperation → appendOperation` 的收尾状态
    （OK / Error）**根本没有画到界面上** —— `statusText` 只在导出纯文本时被拼接。
    Fastboot / 应用管理 / EDL 三处操作行此前显示成「两行一模一样的文本」，既没有
    `....` 也没有 OK/失败标记。已在 `LogView::renderLine` 补上，并加了一条
    `kc-ui-tests` 断言（灌一对操作行 → 文档里必须同时出现 `....` 与 `OK`）。

### 开发者

- 新增调试开关 `--scroll <px>`：把**当前可见页**的 `QScrollArea` 滚到指定位置。
  设置页 / 工具页内容比窗口高，此前只能拍到第一屏，下半部分的新卡片无法取证。
  取「可见」的那个滚动区 —— 页面栈里所有页都是主窗口后代，直接 `findChild` 会摸到别的页。
- 修 `QSpinBox` 样式缺失：全项目此前**一条 QSS 规则都没有**，落回 Windows 原生外观。
  补规则时只画外框、**不碰 `::up-button` / `::down-button`** —— 一旦给这两个子控件写规则，
  就必须同时给 `::up-arrow` / `::down-arrow` 指定 `image`，否则箭头直接消失。

### 构建产物

本次提供**两种**打包方式，按分发场景二选一。

**① 静态单文件（推荐分发）** —— `src/cpp/dist-static/KunClient-2.0.2-upx.exe`

| 项 | 值 |
| --- | --- |
| 大小 | **12,768,768 字节（约 12.2 MB）** |
| MD5 | `706bd86d7e22c3a6da4527f274649450` |
| 形态 | 静态链接 Qt6 的**单文件**，`ldd` 无任何 Qt / 运行库依赖 |
| 打包 | strip（69,870,526 → 41,486,848 字节，减 40%）+ UPX `--best --lzma`（→ 12.2 MB） |
| 校验 | `--netcheck` 通过：`supportsSsl=1 backend=schannel`，服务端可达（401 = 账号或密码错误，符合预期） |
| 未压缩版 | `KunClient-2.0.2.exe`，41,486,848 字节，MD5 `6e674aff302f5ba1532dfb823f856be7` |

**② 动态多文件包（体积换兼容性）** —— `src/cpp/dist/`

| 项 | 值 |
| --- | --- |
| 文件 | `src/cpp/dist/KunClient.exe` |
| 大小 | 1,418,240 字节（strip 后 4,421,120 → UPX 后） |
| MD5 | `9ed29a95771157e053704191eb3ee92a` |
| 打包 | UPX `--best --lzma`（整包 88MB → 29MB；30MB / 40 个文件，含 `platforms` / `styles` / `tls` / `imageformats` 插件） |
| 校验 | 已通过脱环境实测：PATH 中剔除 mingw64 后仍能正常启动（退出码 0） |

> 注：两种产物均为 strip 后的**未加壳**版本（`tools/vmp/VMProtect_Con.exe` 未就位，按
> 「VMP 优先、否则 UPX」的分支落到 UPX）。版本号已同步到 `kc/version.h` 与
> `CMakeLists.txt`（2.0.2），UA 头、关于页、主界面左上角读数随之更新。
> ⚠️ 发版还差一步：**在控制台把「当前版本」改成 2.0.2 并上传新 exe**。服务端
> `app_settings.version` 与官网下载页读的是它，本地改版本号不会自动生效。

---

## 2.0.1 — 2026-10-16

本轮为**界面大版本**：整体改版为 iOS 27 Liquid Glass 视觉，并重排主页、EDL 页与启动流程。
刷写协议栈、缓存机制、账号体系均无变更。

### 界面改版（iOS 27 Liquid Glass）

- **全量换肤**：浅色 / 深色两套样式表按 iOS 27 设计语言整体重写。页面与弹窗共用的基础控件
  规则（输入框、按钮、下拉框、列表、进度条、滚动条、菜单、提示条）与各弹窗专属规则
  全部统一到新的配色与圆角体系。强调色统一为系统蓝 `#0A84FF`；
  圆角体系：胶囊 999 / 控件 12 / 卡片 20 / 弹窗 26 / 主壳 30。
- **主/危险动作保持「浅底 + 描边 + 字重」**，不使用实心填充按钮。
- **图标重绘**：勾选图标（选中 / 未选中）与品牌 logo 按新强调色重新生成，
  矢量源与 PNG 资源同步更新。

### 主页

- 整体重排为三段式：顶部「设备状态」卡片 + 右侧「快捷操作」5×2 玻璃瓦片；
  中部「设备信息」由表格改为**三列键值网格**（卡片内滚动）；底部日志卡片。

### EDL 刷写页

- **「云端引导库」入口移动**：从页面顶部快捷条移到**高通引导程序选择框**右侧，
  与 firehose 输入框同排 —— 选引导文件时不必再来回跳。
- **「高级功能」改为弹窗**：撤掉顶部「刷机界面 / 高级功能」双页签，
  页头改为静态标题 + 右上「高级功能 ›」入口，点击弹出功能面板。
- **重启列表重组**：右下角「重启设备 ▾」按三段分组 ——
  `重启到系统` / `重启到 9008` ｜ `重启到 Recovery` / `重启到 FastbootD` ｜
  `FDL 进入 EDL（小米）`。
- **FDL 不再占独立页**：撤掉「小米 EDL」独立页签，改由重启菜单唤起弹窗，
  **打开即自动执行**完整流程。

### 外壳与状态栏

- **EDL 链路读数并入外壳状态栏**：内嵌 EDL 刷写窗底部原来的三格并进外壳底部状态栏，
  新增「协议:」「状态:」两段；链路异常时「状态:」自动转为警示色。
  嵌入模式下 EDL 窗自己的整条页脚收起，不再重复占位。
- **新增状态栏跑马灯**：底部一条滚动文本带。设置里填了「个性签名」就滚签名，
  没填则每 12 秒轮播一条提示文案；鼠标悬停自动暂停，关闭动画时退化为静态显示。

### 启动流程

- **加载窗口重做**：原为系统原生边框小窗，现改为无边框玻璃卡片，含
  **两步状态轨道**（辅助工具 / 投屏工具，四态：等待中 / 进行中 / 已完成 / 已跳过）、
  右侧百分比与胶囊进度条。下载逻辑不变，失败仍不阻断启动。
- **登录 / 注册窗口**：纳入新样式体系（圆角卡片、下划线式页签、蓝色勾选框）。

### 修复

- **快捷操作瓦片高度失效**：代码中设置的固定高度被样式表接管后**无声忽略**，
  瓦片被压成 20px。改为由样式表定义高度（44px，同时满足触摸目标下限）。
- **加载窗步骤状态颜色不刷新**：颜色由父控件属性驱动子控件时，子控件不会重绘，
  导致「✓ / 已完成」始终显示为初始灰色。改为状态直接下发到各控件并各自刷新。

### 界面动效（2026-10-17 补充）

把「切页」从硬切改成真正的空间转场，并把同一时刻还在硬跳的几处顶栏 / 面板内容一起补上动效。

- **点图标进页 = 从图标里长出来**（新增 `Mode::Zoom`）：页面从被点的那个图标中心起跳、
  边放大边淡入（0.50 → 1.0，前 25% 淡入），主屏原地压暗并轻微失焦，页面四周带一圈投影。
  页间跳转 / 命令行跳转拿不到图标矩形时自动退回推入转场。
- **转场加景深**：旧页缩小到 0.925、压暗 20%、**渐进失焦**（同源模糊层按 `t²` 叠上去，
  不是突然糊掉）；新页从 1.035 收束到 1.0 推入。两页不再同尺寸同清晰度平移。
- **前缘双层投影 + 1px 高光边**：贴边一层窄而浓的接触影（26px）+ 外面一层宽而淡的
  环境影（150px），边缘再加一道 1.5px 的「纸边」高光，读得出纸张厚度。
- **转场时长 360 → 400ms，曲线换 appleEase**：加了层次之后 silkEase 的
  「前 20% 走完 80%」会让层次来不及看清，反而像闪了一下。
- **修掉页面玻璃底透出旧页**：页面快照是液态玻璃、带大量透明区，叠在旧页上会把旧页的
  图标文字透上来（Zoom 里尤其明显 —— 页面已铺满屏，底下还看得见主屏图标）。
  新页绘制时按**同一份切片几何**先铺一层衬底色，边缘严丝合缝。
- **页面转场改为「推入」**：新页整幅从行进方向推入（前进从右、后退从左），旧页向反方向
  让位；新页进入侧带一条投影，投影浓度跟主题走（深色底 170 / 浅色底 80，
  浅色底上同样的黑会糊成一条脏缝）。
- **转场带轻微透视**：`rotateY` 从 15° 收到 0，**在 90% 处收干净** —— 末尾若还带角度，
  透视会让页面缩窄、右边缘露出一条旧页的缝。旋转轴取**页面自身**的宽度比例，
  不能钉在画布边缘（页面推入后离轴越远，透视越狠，右半幅会被压成一条）。
- **修掉切页重影**：早先新旧两页都做半透明叠化（新页 0.25→1、旧页 1→0.1），
  两套文字互相穿透，看着像重影而不是翻页。现在新页实心，受光变暗改为**叠黑**而不是
  乘进 opacity（乘进 alpha 会让本该实心的新页半透明，下面的旧页又透上来）。
- **修掉转场方向反了**：从主屏进页曾被判成「后退」，新页从左边推入。
- **顶栏页名交叉淡化**：页名属于顶栏（不在转场快照里），原来在页面还在推入时就
  `setText` 硬跳。现在旧名压下层淡出、新名上层淡入，两层叠在同一个网格格子里，
  页名和页面同时到位。
- **控制中心磁贴错峰点亮**：面板下滑的同时，8 块磁贴按「从左到右、从上到下」
  每格间隔 18ms 淡入，不再整块板子一起闪一下。
- **新增纯透明度原语** `Motion::fadeIn` / `fadeOut`：布局管辖的控件不能用
  `reveal`/`conceal`（它们内部 `move()`，会被布局重排抹掉，只剩淡入还闪一下错位）。

### 转场：背景消失与切页卡顿（2026-10-17 二轮修复）

- **转场期间背景不再消失**：叠层原来用**纯色**铺满整块内容区，那 400ms 里壁纸 /
  视频背景整块消失、切完才「跳」回来。现在叠层拿外壳渲染的**壁纸快照**当衬底
  （`MainShell::stackBackdrop()`：底色 + 环境色晕 + 照片 / 视频当前帧），
  透过新页玻璃看到的就是静止的壁纸 —— 页面在动、背景不动。
- **切页卡顿**：实测单帧 14~18ms，400ms 只画出 9 帧。四个来源逐个砍掉：
  - 切片数固定 32 片 → **按角度自适应 8~14 片**（透视是二阶效应，16° 用 10 片
    的几何误差只有 0.4px，看不出台阶）；
  - 几乎无旋转时走**整幅一次绘制**的快速路径，不再逐切片；
  - 旧页只画「新页还没盖到」的那条带（`setClipRect`），省掉半屏；
  - 失焦层角度归零（已经糊了，7° 根本看不出来）并推迟到 t>0.26 才出现；
  - 新页衬底从**逐片铺**改成**整幅一次**；Fluid 里旧页已裁到不重叠区，衬底整个
    关掉；Zoom 在新页不透明后直接把旧页挖掉（`QRegion` 减法）。
  - 另外两处：`WA_OpaquePaintEvent`（省一次全屏擦除）；KenBurns 定时器在转场期间
    跳过 `update()`（它每次都是整窗重绘，会和动画抢同一个核）。
  - 稳态实测 **单帧 14.3ms → 3.4ms，400ms 内 9 帧 → 26~28 帧（约 65~70fps）**。
- 新页 `scale` 1.035 → 1.0、`rotateY` 16° → 10°（且 72% 前收干净）：略大收束带来的
  那点「逼近感」换不回每帧一次全幅重采样；纵深仍由旧页后退 + 投影 + 高光边表达。
- 新增两个探针：`KC_TRANSITION_STATS=1` 打一行「tick / 帧数 / 平均 / 最慢」；
  `KC_NAV_GAP=<ms>` 调 `--page A --page B` 的跳转间隔（默认 400ms）——
  冷启动那一下页面正在做首次激活（枚举设备 / 扫目录），量出来的帧率反映的是
  初始化开销而不是转场本身。

### 控制台重构：灵动岛切换器 + 左滑控制中心（2026-10-18）

用户口径：「灵动岛下来改为切换页面的控制台，抛弃现在的图标颜色，这个页面向左滑是
控制中心，默认显示为主页，然后把现在这个删掉，这些都需要过渡动画。」

- **灵动岛展开态 = 页面切换器**：原来的「五行读数 + 一排快捷按钮」整块撤掉 ——
  那些读数在底部状态栏和页面里都有。现在是 6 列 × 3 行页面卡片（主屏 + 15 个可见页），
  卡片 = 矢量图标 + 页名，当前页带一圈强调色描边。点卡片直接跳页。
  卡片在岛拉到 55% 之后按「行优先」逐张淡入（`cardReveal()`，启动间隔按卡片总数均分，
  写死步长会让最后一排永远停在半透明）。
- **主屏图标放弃配色，统一成半透明玻璃方块**：原来一 app 一色（iOS 色板），15 个
  高饱和色块把用户自己挑的壁纸全盖住了；深色主题下深色瓦片（终端 / 设置）还会糊进背景。
  现在材质与卡片一致（竖向渐变 + 顶边高光 + 1px 描边），识别度靠字形。
- **控制中心从「顶部下拉抽屉」变成「主屏右边的一页」**（`ui/pages/ControlCenterPage`）：
  8 块磁贴 / 2 条滑杆 / 4 个状态芯片 / 4 个快捷入口原样保留，但不再自己画玻璃、不再抓背板、
  不再管理开合状态 —— 它就是页面栈里的一页（隐藏页：不上主屏网格，但进灵动岛切换器）。
  旧的 `ui/widgets/ControlCenter.{h,cpp}`、`ensureControlBackdrop()`、
  `--cc-cycle` 探针一并删除。
- **横滑跟手转场**（`PageTransition::begin/drive/settle`）：主屏往左拖，控制中心跟着
  手指进来；松手按「位移 > 26% 或往目标方向甩过 620px/s」决定落定还是回弹。
  复用 Fluid 的几何（旧页后退 + 失焦 + 双层投影 + 前缘高光），只是进度由手势驱动。
  - 🔴 目标页快照不能 `page->grab()`：`QStackedLayout` 是 StackOne 模式，只给**当前页**
    摆几何，隐藏页停在 640×480，抓出来是一张空白；而且页面自己透明、玻璃底画在
    `QStackedWidget` 上。`grabPageInStack()` 临时切页 + 摆几何 + 切 `[console]` 属性
    再抓，同步渲染不会闪。
  - 🔴 滑杆 / 输入框上的横拖不接手势（否则控制中心的滑杆永远拖不动）；
    顶栏上的横拖也不接（那里会走 `startSystemMove`，收不到 release）。
  - 🔴 落定时**先切页面栈再补完**：叠层不透明，提前切看不出来；反过来收尾那一帧
    会露出还没切走的旧页。
- 新探针 `--swipe-preview <0~1>`：把横滑定格在指定进度截图取证（跟手转场最容易
  出的问题是「手指到 30% 画面却已经 80%」，无头环境没有手指）。
- **灵动岛展开时的背景压暗层**（`IslandScrim`，`MainShell` 内私有类）：面板贴顶展开
  后，下沿正好切在主屏图标网格的「第一排图标与它的文字标签之间」——图标被面板挡住、
  标签却露在外面，一串「Qualcomm / FASTBOOT / Payload …」孤零零浮着，像渲染错位。
  面板高度固定、各页排布又各不相同，调高度永远对不齐，所以改成把面板底下的内容整体
  压暗（浅色 41% / 深色 26%，浓度跟着 `expansion` 同一条补间走）。
  - 🔴 必须盖满整个 central：只盖页面栈会在顶栏下沿留一道横贯整窗的亮度台阶。
  - 🔴 暗层与灵动岛都是 central 的直接子控件，靠「先建暗层、后建岛并 raise()」定层级；
    运行时再 `raise()` 会把暗层顶到岛上面（面板整个蒙上一层灰）。
  - 🔴 岛体 alpha 从 243 按展开进度插到 255：243 时底下页面还透 5%，第 3 行右侧的
    两个空槽里能清楚看到主屏图标鬼影。
  - 深色主题下这层压暗会把面板边界一起糊掉，所以展开态把岛体描边从 26 提到 44。

### 开发者

- 新增调试开关 `--login`：忽略本地已存登录凭据，强制弹出登录框
  （本机记住登录后登录页会被合法跳过，此前无法用截图探针取证）。
- 新增调试开关 `--preload`：直接打开启动加载窗取证，抓图时机可用
  `KC_PRELOAD_SHOT_MS` 调整。

### 构建产物

本次提供**两种**打包方式，按分发场景二选一。

**① 静态单文件（推荐分发）** —— `src/cpp/dist-static/KunClient-2.0.1-upx.exe`

| 项 | 值 |
| --- | --- |
| 大小 | **12,622,848 字节（约 12.0 MB）** |
| MD5 | `3184799ff9d4ad7c2240b5a9a4b6b457` |
| 形态 | 静态链接 Qt6 的**单文件**，`ldd` 无任何 Qt / 运行库依赖 |
| 打包 | strip（69.1 MB → 41.1 MB，减 40%）+ UPX `--best --lzma`（→ 12.0 MB） |
| 校验 | `upx -t` 通过；**空目录 + PATH 剔除 MSYS2** 后独立启动正常，界面渲染正确 |

**② 动态多文件包（体积换兼容性）** —— `src/cpp/dist/`

| 项 | 值 |
| --- | --- |
| 文件 | `src/cpp/dist/KunClient.exe` |
| 大小 | 3,889,152 字节（strip 后，较未 strip 减少 28%） |
| MD5 | `9234e398f9c257ecc75fbfcfea137369` |
| 打包 | 40 个文件 / 89 MB（含 Qt6 运行库、`platforms` / `styles` / `tls` / `imageformats` 插件） |
| 校验 | 已通过脱环境实测：PATH 中剔除 mingw64 后仍能正常启动（退出码 0） |

> 注：本次构建未启用 VMProtect 商业壳（未找到 `tools/vmp/VMProtect_Con.exe`），
> 两种产物均为 strip 后的未加壳版本。

#### 关于 UPX 压缩

- 压缩参数统一为 `--best --lzma`，压缩后可执行文件仍能正常运行（已实测）。
- 🔴 **`platforms/qwindows.dll` 不能压缩**：它是 Qt 启动最早加载的平台插件，压缩后
  `LoadLibrary` 失败、进程直接起不来（症状是**退出码 127 且无任何错误输出**，极易误判为
  缺 DLL）。动态包的构建脚本已把它排除在压缩列表之外；静态单文件不含该插件，不受影响。
- ⚠️ UPX 壳在 360 / 火绒等杀软上**有误报风险**，正式分发前建议先过一遍查杀。
  若被误报，改用动态包或去掉 UPX（`--no-upx`）重新构建。
- ⚠️ 排查崩溃时请用 `--no-upx` 构建：压缩后栈回溯看到的是 UPX 的解压桩，不是真实地址。
- UPX 与 VMProtect 互斥，构建脚本按「保护优先于压缩」排序（VMP 齐备则跳过 UPX）。
