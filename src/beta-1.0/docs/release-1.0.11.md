# KunClient 1.0.11 发布说明

发布日期：2026-12-27
渠道：Beta 发布后已转正为 Stable；Stable / Beta / Legacy / 官网均为 1.0.11。

## 更新内容

### 新增 ROM 工具箱
- 工作台顶部新增「ROM功能」菜单，安卓工具箱新增「ROM 工具箱」入口。
- ROM 工具箱提供 MTK / 欧加官方 ROM 的 **Meta Super 扫描与合成**：
  - 选到 `IMAGES` / `META` / `MY_MANIFEST` 子目录时自动回到解包根目录；
  - 读取 `MY_MANIFEST/build.*.prop` 的 NV，精确匹配 `META/super_def.<NV>.json`；
  - 多个 NV 同时匹配时必须显式指定 `--def`，不猜配置；
  - 生成 raw `super.img` 时复用现有纯 Rust 的 LP 元数据生成与写盘实现，不依赖外部 `lpmake` / `he_raw`。
- 新增 CLI：
  - `storage rom-scan --dir <ROM根目录> [--def META/super_def.xxx.json]`
  - `storage rom-build --dir <ROM根目录> --dry-run`
  - `storage rom-build --dir <ROM根目录> --yes [--def ...] [--out <文件>] [--overwrite]`
- 写盘保护：
  - 默认输出到 `<ROM根目录>/ROM_OUT/super.img`，只读取原镜像、不改原 `IMAGES` 镜像；
  - 未加 `--yes` 不写盘；目标已存在时默认拒绝，覆盖需显式加 `--overwrite`；
  - 临时文件完整写完后替换目标；UI 的生成操作在后台线程执行，不阻塞界面。
- ROM 工具箱同时接入已有能力：MTK OFP 条目查看/解包，并直达 Payload 提取、Super 合并 / 安卓工具箱。

### 范围说明
- 本次未实现参考程序中的 QCN IMEI 改写、OPPO 预加载修补、华为 / vivo LK 解锁修补、BIN / QC OFP 解包、PGPT 转 scatter；ROM 页面已明确标注，不放占位按钮。

## 产物
- 单文件 exe：`dist-single/KunClient-1.0.11.exe`
  （37,239,694 字节，35.51 MB）
- SHA-256：`915b216e3b1a79b5c72c1efdfafdd956ae4bf09d503f940eedd04e7731856499`
- 已上传并更新线上：
  - `https://kunawa.cn/assets/KunClient-1.0.11.exe`
  - `https://kunawa.cn/assets/KunClient-1.0.11.exe.sig.json`
  - `https://kunawa.cn/assets/update-manifest-beta.json`
  - `https://kunawa.cn/assets/update-manifest.json`
- 在线版本：Stable / Beta / Legacy `/api/app/version` 与官网 `/api/v2/site/info` 均为 **1.0.11**；
  `downloadUrl=/assets/KunClient-1.0.11.exe`，`forceUpdate=false`，`sizeText=35.5 MB`。

## 验证
- `cargo test -p kun-storage --offline`：137 项通过（含新增 Meta Super 扫描 3 项）。
- `cargo test -p kun-cli --offline`：60 项通过，1 项需要本机归档的测试忽略；新增 `rom_meta_super_cli` 黑盒测试 2 项通过。
- `cargo test -p kun-ui --tests --offline`：22 个测试套件 266 项通过；最终 UI 微调后 `rom_tools_contract` 3 项与 `cargo check -p kun-ui` 通过。
- 实际以测试 ROM 生成 `super.img`，现有 `lpunpack --list` 能解析出 `system`、`vendor` 分区；验证未加 `--yes` 不写盘、默认拒绝覆盖。
- `build-single-beta.ps1` 发布构建通过：`--version` 输出 1.0.11，CLI/busybox ✓，GUI 启动 10 秒未崩，资源展开 63 个文件。
- 发布包内 `storage rom-scan` 与 `storage rom-build --dry-run` 冒烟通过。
- Beta 发布后转正 Stable；线上两个签名清单均通过 sha256 与 ECDSA P-256 验签；
  直链 GET 全量下载 37,239,694 字节，sha256 与本地一致，尾部 `KCEMBED1` 存在。

## 备份
- 发布前数据库备份：`database.sqlite.bak-2026-12-27-pre-1.0.11`、`database.sqlite.bak-2026-12-27-pre-1.0.11-stable`
- 旧清单备份：`assets/update-manifest-beta.json.bak-pre-1.0.11`、`assets/update-manifest.json.bak-pre-1.0.11-stable`
