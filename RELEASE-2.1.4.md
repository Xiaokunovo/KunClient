# KunClient 2.1.4 — 发版说明（修复「进入读取模式失败」）

> 版本号 **2.1.4**（2.1.3 基础上修复读取模式失败）
> 发布日期：2026-11-01

---

## 一、问题与修复

**现象（实机反馈）**：

```
进入读取模式失败：INFO: Calling handler for getstorageinfo | INFO: Device Total Logical
Blocks: 0x3a8c000 | ... | INFO: {"storage_info": {...}} | ... UFS ... SAMSUNG
KLUEG4RHKF-F0H1
```

读取分区表 / 备份分区时进不了 RAW 模式，错误内容全是 getstorageinfo 的日志。

**根因**：

1. Samsung UFS 首次 `getstorageinfo` 要初始化并打印整段 UFS 参数，可能超过原来的
   8 秒超时；超时后设备仍会把**迟到的 ACK + 日志**发上来。
2. 下一次 `<read>` 命令调用 `receiveResponse()` 时，先读到的正是这条**旧 ACK**
   （没有 `rawmode` 属性）→ 被当成自己的响应 → `enteredRawMode=false`，
   并把旧日志当失败原因显示出来。设备随后真正的 read ACK 反而没人读。

**修复**（`protocol/Firehose.cpp`）：

- `getstorageinfo` 超时 8s → **20s**；失败后清空串口残留并**自动重试一次**；
- 所有 Firehose 命令失败后清空串口残留（`transact` 失败路径），避免下一条命令错帧；
- `<read>` / `<program>` 等待 ACK 时**容忍不带 rawmode 的 ACK**（疑似上一条命令迟到）：
  继续等本次真正的 rawmode ACK，而不是立刻判失败；
- 读取超时时若曾收到「ACK 无 rawmode」，错误信息会明确指出「协议失步」，
  不再是误导性的 UFS 日志。
- 新增 2 条协议回归测试：
  - `read skips a stale non-rawmode ACK and waits for the real one`
  - `getstorageinfo retries once after a timeout and succeeds`
  （`kc-edlproto-tests` 全过）

---

## 二、发版产物（线上）

| 项 | 值 |
|---|---|
| 线上版本 | **2.1.4**（`forceUpdate=false`，`updateEnabled=true`） |
| 主下载 | `https://kunawa.cn/assets/KunClient-2.1.4.exe`（8,670,208 B / 8.27 MB） |
| 7z 完整包 | `https://kunawa.cn/assets/KunClient-2.1.4.7z`（55,685,975 B / 53.1 MB，含 y700root） |
| 主包 MD5 | `4a4fe37165e0a3adf65c7cf74953095e` |
| 主包 SHA-256 | `04ef31881abd78f7c14b9ab208cb9e6b8ea0c347e2ba677632006c71fb9e14dc` |
| 7z MD5 | `2b5f888e2e1e82d5c843d08431dfa58f` |
| 服务端签名 | `/assets/KunClient-2.1.4.exe.sig.json` 已上传（API 已下发 sha256 + sig） |

### 线上验收（实测）

```
/api/v2/app/version → version=2.1.4  forceUpdate=false  updateEnabled=true
下载线上包 → 客户端自己的 UpdateVerifier：ok=1 hashOk=1 sigOk=1
```

---

## 三、怎么更新

- **已经在 2.1.3 上的用户**：设置 → 检查更新 → 下载 → 安装（2.1.3 已修复云端更新
  的安装脚本，能正常替换）。
- **2.1.2 及更早的客户端**：旧版安装脚本自身有 bug（正斜杠路径），无法自动安装，
  需手动下载一次 2.1.4（官网 exe 或 7z 完整包）。
- Y700 的 Root / 固件下载需要 62 MB 的 `y700root` 资源；要完整功能请下 7z 完整包。

---

## 四、如果仍失败

请把「进入读取模式失败」**之前**的完整日志发来，尤其是：

- `发送 Firehose 命令：<read/…>`（能看到 SECTOR_SIZE / start_sector / LUN）
- `存储信息查询跳过：…` 或 `getstorageinfo 失败（…），已清空串口残留并重试一次`
- `读取 LUN x 主 GPT` / `读取分区 …`

这些行能直接区分「设备 NAK」还是「协议失步」，以及是不是参数（LUN / 扇区大小）问题。

---

## 六、国内镜像（Gitee，免登录）

Cloudflare 国内线路实测被路由到 AMS（阿姆斯特丹），单线程 ~0.48 MB/s、8 路并发也不提升；
国内镜像可达 3.5–4.6 MB/s。因此 2.1.4 起官网下载主按钮指向 **Gitee 镜像**（Cloudflare 保留为备用）：

- 镜像页面：https://gitee.com/Xiaokunovoawa/kun-client/tree/mirror
- 主程序 `KunClient-2.1.4.exe`（8.67 MB）：免登录直链，实测 **4.2 秒**（~2.1 MB/s）
- 完整包 53.1 MB：Gitee 未登录单文件上限约 10 MB，拆成 6 个 <10 MB 分卷
  （`.7z.001` ~ `.006`），全部下载后用 7-Zip 打开 `.001` 解压；实测 7 个文件共 32 秒
- 校验和与官网一致：exe SHA-256 `04ef3188…14dc`、7z SHA-256 `d41ee310…7ea2`

发版脚本：`tools/publish-gitee-mirror.sh`（自动分卷 + 生成 README + 强推 mirror 分支）。

> 自动更新仍走 Cloudflare（8.27 MB ≈ 18 秒）；如需要也可把 `downloadUrl` 切到 Gitee 直链
> （签名里只认文件名 `KunClient-<ver>.exe`，切换后验签不受影响，但会依赖 Gitee 可用性）。
