# KunClient 1.0.5 发布说明

发布日期：2026-12-26

## 更新内容

### 修复「记住登录凭证」失效
- 原因：1.0.4 重做登录窗时去掉了启动时的凭据回填，只保留了登录成功后的加密落盘；用户勾选「记住登录凭证」后，下次启动仍是空白窗口。
- 修复：
  - 没有保存过凭据 / 密钥的新用户：登录窗仍**默认不勾选任何选项**、保持空白。
  - 之前主动勾选并成功登录的用户：启动时从 DPAPI 加密的 `credentials.dat` / `key.dat` 读回凭据，自动回填用户名和密码并勾选「记住登录凭证」（Key 登录则回填密钥并勾选「Key 认证登录」+「记住密钥」）。
  - 登录时仍未勾选「记住登录凭证」的，会清除本机保存的旧凭据，不会误回填。
- 新增/更新契约测试 `login_window_defaults_unchecked_and_blank`：校验首次启动默认全不勾选，同时校验存在已保存凭据时必须回填并勾选。

### 包含 1.0.4 全部更新
- 小巧简洁的单栏登录窗（372×372）。
- 删除订阅页面，未订阅弹窗提示「尊敬的用户您还没有订阅无法使用该功能」。
- 云端驱动页：真实云端清单 + `刷机驱动（第一次刷机必须安装）.exe`，8 段并发下载、真实进度、运行安装包。
- 登录与下载网络优化：直连源站 / Cloudflare 自动择优 + 失败切换，下载恢复多线程 Range 分段。
- 退出清理与日志滚动修复等同版本改动（详见 `docs/release-1.0.4.md`）。

## 产物
- `dist-single/KunClient-1.0.5.exe`（21,654,039 字节）
- SHA-256：`259a84fc547f28bc9f6d71e8a86563566ee389667aacf121d9c071eb17d015a6`
- 已生成并上传签名清单：`KunClient-1.0.5.exe.sig.json`、`update-manifest.json`、`update-manifest-beta.json`
- 线上已发布：`https://kunawa.cn/api/v2/app/version?channel=beta` 返回 `1.0.5`，`downloadUrl=/assets/KunClient-1.0.5.exe`；数据库备份 `database.sqlite.bak-20261226-pre-1.0.5`。

## 验证
- `cargo test -p kun-ui --offline --test dialog_pages_contract`：8 项通过（含登录窗默认不勾选与凭据回填契约）。
- `build-single-beta.ps1` 单文件构建与脱环境冒烟通过（`--version` 输出 1.0.5，GUI 启动 10 秒未崩）。
- 线上 `/api/v2/app/version?channel=beta` 返回 1.0.5。
---

## 2026-12-27 重新发布（按用户要求将版本号设为 1.0.5，含最新 SukiSU Nova v3.0.1 适配）

发布日期：2026-12-27

- 版本号：`Cargo.toml` / `Cargo.lock` 全部设为 **1.0.5**；`--version` 输出 1.0.5；其余代码与 1.0.10 完全一致（含 SukiSU Nova v3.0.1、android17-6.18 kg5/kg6 适配、6 种面具）。
- 构建产物：`dist-single/KunClient-1.0.5-20261227.exe`（37,150,606 字节，35.43 MB），SHA-256 `8a86ae78e1cfad12db70c1dc72969d24bbc470223e1b9e1ac5cafcaf24f7aba7`；资源包 27,567,990 B，冒烟 `--version` 1.0.5、CLI/busybox ✓、GUI 10s 未崩、cache 63 个文件。
- 文件名带 `20261227`：因 `/assets/KunClient-<版本>.exe` 会被 Cloudflare 边缘缓存 24h，复用旧文件名 `KunClient-1.0.5.exe` 时 CDN 继续返回 2026-12-26 的旧 1.0.5（ETag/age 验证为旧包）；改为新 URL `KunClient-1.0.5-20261227.exe` 使 CDN 必然回源到新包，已实测 GET 全量 SHA-256 与本地一致（CF HIT age 31s）。
- 发布状态：Stable / Beta / Legacy / 官网均为 1.0.5，`downloadUrl`、`packageUrl` 均为 `/assets/KunClient-1.0.5-20261227.exe`；签名清单 `update-manifest.json` / `update-manifest-beta.json` 版本 1.0.5、file `KunClient-1.0.5-20261227.exe`，sha256 一致 + 公钥验签 OK。
- 备份：旧 1.0.5 产物已备份至 `tmp/backup-old-1.0.5-20261226/`；数据库备份 `database.sqlite.bak-2026-12-27-pre-1.0.5`、`database.sqlite.bak-2026-12-27-pre-1.0.5-023650`、`database.sqlite.bak-2026-12-27-pre-1.0.5-stable`；旧 Stable 1.0.10 与 1.0.10 安装包保留未删。
- 注意：按 `version_newer` 语义比较，1.0.5 小于 1.0.6~1.0.10，故已安装 1.0.6~1.0.10 的客户端不会自动提示「降级」到 1.0.5；低于 1.0.5 的旧客户端与官网新下载会拿到本版本。`tests`：`cargo test -p kun-ui --offline` 21 个测试套件全部通过，0 失败。
