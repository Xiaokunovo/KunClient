# 云端功能接线说明（Rust 版）

> 本文件说明「云端功能在代码里怎么接通、怎么配置」，区别于 README/PORTING 的移植进度口径。

## 总览

| 能力 | 客户端 | 服务端 | 状态 |
|---|---|---|---|
| 握手 / 签名 / GCM 信封 | `kun-app::net::ApiClient` | `/api/v2/client/handshake` | ✅ 真机可用 |
| 登录（验证码 / key-login）/ token | `kun-app::auth::AuthSession` | `/api/v2/auth/*`、`/api/v2/login` | ✅ 已接通 |
| 订阅 / 套餐 / 订单 / 兑换 / 试用 | `kun-app::billing_service` | `/api/v2/subscription/*` | ✅ 已接通 |
| Bug 反馈 | `api feedback` | `/api/v2/feedback` | ✅ 已接通 |
| 云端驱动清单 | `CloudDriverPage` → `api drivers` | `/api/v2/packages/drivers` | ✅ 已接通 |
| 云端固件目录 | `api firmware` / 云端驱动页按钮 | `/api/v2/firmware/catalog` | ✅ 已接通（失败回落内置官方入口） |
| 会话日志上传 | `logs upload` / 设置页按钮 | `/api/v2/client/logs` | ✅ 已接通（登录后，限流 5 份/小时） |
| 环境检测 / 匿名上报 | `env check` / `env report` / 启动驱动 | `/api/v2/client/env/challenge-anon`、`/anonymous` | ✅ 已接通（C++ `EnvReportService` 全量移植；默认关闭，需设置页显式同意，见下） |
| 云端自更新 | `update apply` / 关于页、设置页按钮 | `/api/v2/app/version`、`/api/v2/app/update-manifest`、`/api/v2/app/download/:file` | ✅ 全链路接通（需配置验签公钥） |

## 自更新安全模型

更新链路固定为：

```
/api/v2/app/version（签名会话 + 登录态）
  → /api/v2/app/update-manifest（离线签名的清单）
  → /api/v2/app/download/<file>?t=<票据>（服务端支持 HTTP Range，8 段并发下载）
  → SHA-256 比对 + ECDSA P-256 验签
  → 生成 Windows 安装脚本 → 启动脚本 → 程序退出/重启
```

- **只有哈希不够**：哈希和包来自同一台服务器，必须再验 ECDSA P-256 签名。
- **失败关闭**：验签公钥未配置、哈希不符、签名无效 → 删除已下载包并拒绝安装。
- 客户端库 `UpdateService::run()` 只生成脚本、不执行；执行由 UI 侧的 `run_and_apply()` 在验签通过后完成。
- 服务端只负责**分发**离线生成好的清单，不持有签名私钥。

## 配置步骤（发布者）

### 1. 生成签名密钥（构建机离线，私钥绝不进仓库/服务器）

```bash
openssl ecparam -name prime256v1 -genkey -noout -out update-private.pem
# 65 字节未压缩 SEC1 公钥 → base64
openssl ec -in update-private.pem -pubout -outform DER 2>/dev/null | tail -c 65 | base64 -w0
```

### 2. 注入验签公钥（二选一）

- 构建期环境变量：`KUN_UPDATE_PUBLIC_KEY_BASE64=<上一步输出的 base64>`
- 运行期文件：`KUN_UPDATE_PUBLIC_KEY_FILE=<文件路径>`，文件内容为上一步的 base64（允许首尾空白）

两者都不存在时 `P256Verifier::from_env()` 未配置，`update apply` 会明确返回「更新已禁用」而不下载/安装。

### 3. 生成并部署签名清单

```bash
node tools/sign-update.mjs \
  --key update-private.pem \
  --version 1.0.1 \
  --file KunClient-1.0.1.exe \
  --package dist/KunClient-1.0.1.exe \
  --out assets/update-manifest.json
```

把清单放到服务端的 `assets_dir/update-manifest.json`，把安装包放到 `assets_dir/`（文件名必须与 `download_url` 设置指向的文件名一致，服务端按白名单校验）。

### 4. 服务端设置

| 设置项 | 说明 |
|---|---|
| `version` | 最新版本号（与清单 version 一致） |
| `download_url` | 安装包 URL，决定下载白名单 |
| `force_update` | 是否强制更新 |
| `min_client_version` | 最低客户端版本闸门 |
| `cloud_update_enabled` | 云端更新总开关，默认 `1` |
| `internal_stage` | 内测阶段开关，`1` 时云端更新关闭（返回 403） |

## CI（可选）

GitHub Actions 的 `rust-workspace` job 在配置了仓库 Secret `UPDATE_PRIVATE_KEY_B64`（私钥 DER/PEM 的 base64）与变量 `UPDATE_PACKAGE_PATH`（待签名安装包路径）后，会在 tag 构建时自动生成 `assets/update-manifest.json`；两者缺一就跳过，私钥用完立即删除，绝不进产物/仓库。本地构建仍按上面的命令手工签名。

## 运行时资源云端下载（adb / fastboot / scrcpy）

客户端不再要求用户手工放置工具目录。服务端部署以下资源包后即可在 UI 内一键下载安装:

| 资源 | 服务端文件 | meta 接口 | 文件接口 |
|---|---|---|---|
| platform-tools | `assets/tools.zip` | `GET /api/v2/packages/tools/meta` | `GET /api/v2/packages/tools/file` |
| scrcpy | `assets/scrcpy.zip` | `GET /api/v2/packages/scrcpy/meta` | `GET /api/v2/packages/scrcpy/file` |

- meta 返回 `{file, size, sha256}`;客户端 8 段 Range 下载后**先验 SHA-256 再解压**,不符即删除下载包。
- 解压做路径穿越防护,并自动剥掉 `platform-tools/`、`scrcpy-win64-vX/` 这类公共顶层目录。
- 安装采用「暂存 → 校验 → 原子替换」:失败保留旧版本,不会把工具目录搞坏。
- UI 入口:投屏弹窗的「云端下载 / 更新 scrcpy」「云端下载 / 更新 adb」,以及云端驱动页的同名按钮。
- 缓存目录:`%LOCALAPPDATA%\KunClientState\cache\platform-tools` 与 `cache\scrcpy`(可用 `KUN_STATE_ROOT` 覆盖)。

## 隐私口径

环境检测默认**不检测、不上报**。产品开关只有设置页「诊断与日志 › 检测运行环境并匿名上报（启动时生效）」= `AppSettings.env_check_enabled`（默认 `false`，v4 迁移强制关闭）；`KUN_ENV_REPORT=1` 仅作开发/测试覆盖。未显式同意时：不读进程、注册表、证书库，不发任何请求。

开启后行为与 C++ 版 `EnvReportService` / `EnvCheckDriver` 一致：

- 启动 3 秒后首检 → 此后每 10 分钟复检；设置里关掉后，下一轮起线程自行退出。
- 采集项只有三类（全部只读）：进程名（整名匹配，30 个抓包工具 + 17 个逆向工具）、系统代理注册表（`ProxyEnable`/`ProxyServer`，**只有抓包工具进程同时在跑**才判 `proxy_intercept` —— Clash/v2rayN 等 VPN 指向 127.0.0.1 不误报）、Root 证书存储的 Subject/Issuer 特征词（`root_ca_injected`）。
- 只上报 mid/high 级信号的命中项（`intercept_tool` / `proxy_intercept` / `root_ca_injected` / `known_tool`）；**环境干净或只有弱信号时不发任何请求**（匿名通道 10 次/10 分钟/IP）。
- 匿名通道：先握手拿签名会话 → `POST /api/v2/client/env/challenge-anon` 取 nonce + puzzle → `sig = hex(HMAC-SHA256(key, nonce + "|" + payload))` → `POST /api/v2/client/env/anonymous`，payload 原文 `{"build":"...","signals":[{"signal":"...","detail":"..."}]}`（手工拼串，键序固定）。失败静默：不重试、不弹窗、不影响刷机。
- 不采集路径、用户名、IP、硬件指纹、文件内容；客户端只采集、只上报，**不做任何处置**。
- 设置页「环境检测」按钮（`env check`）只做本机检测并展示结果（不联网、不上报）；「立即上报」按钮（`env report`）检测 + 匿名上报，需先打开开关。

## 仍需在真实环境确认的事项

- 用真实密钥对走一遍完整发版（清单部署 → 客户端下载 → 验签 → 安装 → 重启）。
- 真机 EDL/MTK/VIP 回归（与云端功能无关，但属于整体发版前置条件）。
- 线上支付/登录写链路的真实流量观察。
