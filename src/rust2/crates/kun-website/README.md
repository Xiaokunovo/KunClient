# kun-website

KunClient 官网的 Rust 重写（axum SSR），是 `_archive/website/`（Next.js 静态导出）的 1:1 平移。

## 页面清单（与原站对应）

| 路径 | 页面 | 说明 |
|---|---|---|
| `/` | 首页 | 原 v7「与客户端一致」版：首屏 / 能力速览 / 能力全景 / 使用流程 / 界面一览 / 下载安装 / 技术规格 / 常见问题 / 关于（鸣谢） |
| `/download` | 下载 | 正式下载以 **kunawa.cn** 为准；GitHub / Gitee 镜像（同一安装包）；三步安装；最近 5 个版本 |
| `/changelog` | 更新日志 | 数据源 `docs/releases/`，**构建期读目录** 嵌入并渲染（见下） |
| `/legal/terms` | 用户协议 | 原 `/terms` 的法务正文原样平移（链接改指 `/legal/*`） |
| `/legal/privacy` | 隐私政策 | 同上 |
| `/legal/disclaimer` | 免责声明 | 同上 |
| `/404` | 404 | 兜底页（fallback） |
| `/health` | 健康检查 | `{"ok":true,"service":"kun-website","impl":"rust"}` |

兼容路由：`/terms` `/privacy` `/disclaimer` → 308 到 `/legal/*`；`/download/` `/changelog/` `/legal/*/` → 308 到无斜杠路径；`/favicon.ico` 直接提供。

所有页面：`Content-Type: text/html; charset=utf-8` + `Cache-Control: no-cache` + `X-Content-Type-Options: nosniff`。

## 下载口径

- 正式下载：<https://kunawa.cn>（官网下载区，最新安装包 `KunClient-Setup-<版本>.exe`）
- Gitee 镜像（完整包，免登录，适合网络受限）：<https://gitee.com/Xiaokunovoawa/kun-client/raw/mirror/>
- GitHub（源码 + 发行版）：<https://github.com/Xiaokunovo/KunClient>
- 安装包内含 platform-tools（adb / fastboot）与 scrcpy，无需另装运行环境。
- 仅限对本人合法拥有、或已获得所有者明确授权的设备使用；刷机有风险，操作前请备份。
- KunClient 客户端源码以 **GPL-3.0-only** 开源（仓库根 `LICENSE`，SPDX 标识 `GPL-3.0-only`）。

## 更新日志数据源（构建期读目录）

`build.rs` 在 `cargo build` / `cargo test` 时扫描 `docs/releases/`：

1. 匹配 `<major>.<minor>.<patch>.update.txt`（客户端更新弹窗文案）与 `<ver>.md`（完整发版说明）；
2. 按语义化版本**倒序**排列；每个版本从 md（否则 update.txt）中提取第一个 `YYYY-MM-DD` 作为发布日期；
3. 生成 `releases_generated.rs`（`include_str!` 全文嵌入，运行时零文件 IO、零额外依赖）；
4. 同时计算 `assets/site.css` 的 FNV-1a/64 内容指纹 → rustc-env `CSS_HASH`（用于 `/assets/site.<hash>.css` 指纹路由）。

**选择构建期而不是运行时的原因**：产物是单文件可执行程序，部署时不依赖 `docs/` 目录的存在；
新增发版资料只需重新 `cargo build`，无需改代码。

目录位置可用环境变量 **`KUN_RELEASES_DIR=<docs/releases 绝对路径>`** 覆盖（默认 `<repo>/docs/releases`，按 `Cargo.toml` 位置上溯 4 级）。
测试 `changelog_matches_releases_dir` 会从目录实算唯一版本数并断言页面渲染的「共 N 个版本」，防止构建脚本与目录实际内容漂移。

不支持「先占号」：仅含 `.update.txt` 或 `.md` 之一也算一个版本；README.md 与非三段式文件名会被忽略。

## 静态资产与缓存

- 资产复制自 `_archive/website/public/`（logo、favicon、`shots/*.png` 真实客户端截图），另有 `site.css`（= 原 `globals.css` 原样 + 文件末尾「kun-website 增补」区块）和 `site.js`（原站 React 交互的无框架平移：入场揭示 / 导航阴影 / 移动菜单 / FAQ 手风琴 / 进度条 / 回顶）。
- 全部资产 `include_bytes!` 嵌入二进制；`/assets/{*path}` 白名单路由之外一律 404。
- `Content-Length` 显式设置为响应体字节数。
- Cache-Control：
  - `/assets/site.<CSS_HASH>.css` → `public, max-age=31536000, immutable`（内容指纹路由，HTML 里引用的就是它）
  - 其余 `/assets/*`、`/favicon.ico` → `public, max-age=86400`（品牌资产不改名，不给长缓存）
  - HTML / `/health` → `no-cache`

## 依赖

仅 `axum 0.8`（`http1` + `tokio`，不含 `query`/`json`/`multipart`）与 `tokio`（`macros`/`rt-multi-thread`/`net`/`signal`）；
集成测试额外需要 `tower`（`util`，oneshot），不进二进制。无模板引擎、无 serde、无 HTTP 客户端。

## 构建 / 运行 / 测试

```powershell
$env:PATH = 'E:\msys64\mingw64\bin;' + "$env:USERPROFILE\.cargo\bin;" + $env:PATH
cd E:\flashtool\src\rust2
cargo test -p kun-website     # 单元测试（releases 排序/嵌入完整性）+ tests/http.rs（内联请求）
cargo run -p kun-website      # 默认 127.0.0.1:8790；KUN_WEBSITE_LISTEN=0.0.0.0:8790 可改
```

## 原站对应关系与取舍

- 首页视觉/文案 = 原 v7「与客户端一致」版（浅色，对齐客户端主题令牌）；下载入口按任务口径改为 kunawa.cn + GitHub/Gitee 镜像（原站 2026-11-17 起的「QQ 群获取」口径**未**平移）。
- 原站运行时拉 `/api/app/version`、`/api/site/info`、`/api/app/limits` 渲染版本号与订阅开关；本重写为纯静态 SSR，版本号以 `docs/releases/` 最新一版为准（当前 3.1.7），模块列表使用原站 `MODULES` 静态兜底版。订阅口径文案原样保留（28/月、128/年）。
- `/console/`、`/admin/` 为同源相对路径（与原站一致）：作为独立进程运行时这两个路径会 404，需要由同一源站的反向代理托管（Rust 版部署到 kunawa.cn 后即与原部署一致）。
- 订阅制与 GPL-3.0 并存是产品现状：客户端源码 GPL-3.0 开源（可自行编译），订阅服务端闭源、仅校验/分发；见 FAQ #10。
- 原站 `og:image` 用站内 logo；补齐了 `canonical` / `og:url` / `og:locale` / `og:site_name`。
