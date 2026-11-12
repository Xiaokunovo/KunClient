# KunClient 2.1.3 — 发版说明（云端更新修复）

> 版本号 **2.1.3**（2.1.2 基础上修复云端更新「安装失败、回滚」）
> 发布日期：2026-11-01

---

## 一、问题与修复（本次核心）

用户反馈「云更新有问题」。实测复现出**两个独立故障**，都在本次修复：

### ① 服务端没有更新包签名 → 客户端拒绝自动更新

- 现象：客户端检查更新成功、也显示新版本，但下载阶段直接报
  「服务器未提供校验信息，无法安全地自动更新。请到官网手动下载新版本。」
- 根因：服务端 `/api/v2/app/version` 从 `assets/<文件名>.sig.json` 读取
  `sha256` + `sig` 下发；2.1.2 首次发布时**只传了 exe/7z，漏了 `.sig.json`**，
  两个字段为空。客户端 `UpdateService` 是 fail-closed 的（没有校验数据就拒绝下载）。
- 修复：
  - 用 `.keys/update-private.pem`（与客户端内置公钥配对）重新签名
    `KunClient-2.1.2.exe` 并上传 `.sig.json`；
  - **发版脚本 `tools/release-client.js` 增加自动签名 + 上传 + 验收断言**：
    以后每次 `node release-client.js` 都会生成并上传 `<exe>.sig.json`，
    且线上未下发 sha256/sig 或与本地签名不一致时**直接判定发版失败**，不会再漏。

### ② 更新替换脚本路径用正斜杠 → cmd 的 move/copy 失败 → 安装回滚

- 现象：下载完成、签名校验通过，点「安装」后弹
  「更新失败，已回滚到原版本。请到官网手动下载新版本。」，版本不变。
- 根因：`UpdateService::applyUpdate()` 生成的 `apply-update.cmd` 里，
  当前 exe 路径来自 `QCoreApplication::applicationFilePath()`（Qt 永远返回
  `E:/…/KunClient.exe`），而 cmd 内建 `move` / `copy` **不认正斜杠路径**，
  报「文件名、目录名或卷标语法不正确」→ 重试 60 次后回滚。
  2.0.7 ~ 2.1.2 的客户端都带此 bug，所以此前云端更新**从未安装成功过**。
- 修复：
  - `applyUpdate` 中 OLD / NEW / 脚本自身三处路径统一 `QDir::toNativeSeparators()`；
  - 抽出 `kc/update/ApplyScript.h` 纯函数（无副作用、可单测）；
  - `tests/UpdateVerifierTest.cpp` 新增回归断言：脚本里**不允许出现正斜杠 exe 路径**，
    并校验 move/copy/start 流程完整。

> ⚠️ **重要提醒**：修复在 2.1.3 里。2.0.8 ~ 2.1.2 的旧客户端**自身**带 ② 的 bug，
> 无法远程修好 —— 需要**手动下载一次 2.1.3**（官网/7z 包均可）。
> 从 2.1.3 起，后续云端更新可以正常「下载 → 验签 → 安装 → 重启」。
> 同时也说明了为什么之前「更新下载成功但装不上」：不是包坏了，是安装脚本写错了。

---

## 二、发版产物（线上 + 本地）

| 项 | 值 |
|---|---|
| 线上版本 | **2.1.3**（`forceUpdate=false`，`updateEnabled=true`） |
| 主下载 | `https://kunawa.cn/assets/KunClient-2.1.3.exe`（8,670,720 B / 8.27 MB） |
| 7z 完整包 | `https://kunawa.cn/assets/KunClient-2.1.3.7z`（55,683,907 B / 53.1 MB，含 y700root 资源） |
| 主包 MD5 | `f3a39bb42aa3a66c75470f5e23415bdf` |
| 主包 SHA-256 | `22bf4ff435ad8ed804853fd8d0d95d790c417bd7b1592f9c77f16dcc51bfb904` |
| 7z MD5 | `63d8c40458414557837c252b8ba4ff56` |
| 7z SHA-256 | `bdbcdd1cefa7e6e3f938ddf39d2a750ff47b045c5b0cf8a604656b529ba494b4` |
| 服务端签名 | `/assets/KunClient-2.1.3.exe.sig.json` 已上传（sha256 + ECDSA sig） |

本地产物：`src/cpp/dist-static/KunClient-2.1.3.exe`、`KunClient-2.1.3-upx.exe`、
`KunClient-2.1.3.7z`、`KunClient-2.1.3.exe.sig.json`。

### 线上验收记录（实测）

```
GET https://kunawa.cn/api/v2/app/version
  version=2.1.3  forceUpdate=false  updateEnabled=true
  downloadUrl=/assets/KunClient-2.1.3.exe  sizeText=8.3 MB
  sha256=22bf4ff435ad8ed804853fd8d0d95d790c417bd7b1592f9c77f16dcc51bfb904
  sig=MEQCIE8k31j8p8xVAJcDpR5NvKBVattu...（已下发）

下载线上包 → 用客户端自己的 UpdateVerifier 验签：
  ok=1 hashOk=1 sigOk=1 error=
（负向：改一个字节 → hashOk=0，拒绝）

修复后的替换脚本实跑（cloudtest 目录）：
  OLD → KunClient.exe.bak（原 2.0.8 保留）
  NEW → 覆盖为 2.1.3（8,670,720 B），并成功拉起新进程
```

---

## 三、其它变更

- 版本号 2.1.2 → 2.1.3。
- 新增 `kc/update/ApplyScript.h`；`tests/UpdateVerifierTest.cpp` 增加 7 条断言
  （本次 `kc-update-verifier-tests` 全过）。
- 2.1.2 的其余内容不变：Y700 一键免解 Root、Y700 固件下载、机型列表补齐
  一代/二代/三代（仅识别）、鸣谢新增木尘。

---

## 四、验证与回滚

- 单测：`kc-update-verifier-tests` 全过（含新增 ApplyScript 断言）。
- 线上：API 版本/签名/下载直链、客户端代码验签均通过。
- 回滚：旧包（2.0.8 / 2.1.2）仍在服务器 assets；把 `app_settings` 的
  `version` / `download_url` 改回旧值即可（旧 `.sig.json` 也都在）。
- 注意：2.0.8~2.1.2 客户端不能通过云端更新升到 2.1.3（②是客户端旧代码 bug），
  需手动下载一次；这是本次发版必须说明的限制。
