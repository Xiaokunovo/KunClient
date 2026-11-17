# KunClient 发版流程与版本号规范（2026-11 重定）

> 背景：2026-11 连续发了 2.3.1 → 2.3.5 六版，版本号主要落点开始互相打架：
> `app.rc` 停在 2.3.3、官网 `FALLBACK_VERSION` 停在 2.0.4、`RELEASE-2.4.0.md`
> 写的是 2.3.1 的内容、根目录堆满 `RELEASE-*.md` / `CHANGELOG-*.txt`。
> 本规范把「版本号怎么写 / 文档放哪 / 发版怎么走 / 出错怎么回滚」固化成一套流程。

## 1. 版本号怎么写

**三段式 `major.minor.patch`**（x.y.z），不使用第四段。规则（2026-11-12 用户口述确定）：

| 段 | 含义 | 何时 +1 | 举例 |
| --- | --- | --- | --- |
| `major` | **大牌：里程碑 / 商业模式** | 开始收费、免费转订阅、协议大改、引擎重写、用户数据格式不可恢复 | `2.0.0` → **`3.0.0`：订阅收费开闸**；`1.x` → `2.0`：Qt6 重写 |
| `minor` | **小牌：加功能或删功能** | 新页面 / 新通道 / 新支付 / 砍掉某功能；不改变商业模式 | `2.0.0` → `2.2.0`：云端功能恢复；`2.3.0`：MTK 三项能力补齐 |
| `patch` | **修订：修 bug** | 修 bug、打包、文案、小改；**不加功能也不删功能** | `2.3.1` → `2.3.2` 安装包/更新对齐雷达修复；`2.1.4`：读取模式失败修复 |

规则：

- 版本号只增不减；`set-version.js` 检测到降级会直接拒绝（`--allow-downgrade` 仅限热修回退）。
- 打 tag：`git tag -a v<ver> -m "KunClient <ver>"`，tag 名永远 `v` + 三段版本号。
- Windows 资源（`app.rc`）里的 FILEVERSION/PRODUCTVERSION 写 `x,y,z,0`（第四段恒 0）；
  `kVersionBuild` 仅保留占位、恒 0，不参与对外版本号。
- 预发布不占版本号：内测包用文件名后缀（如 `-min`），不写成 `2.3.6-beta1`。
- 一次发版**只占一个版本号**；按「可独立验收的一批改动」发，不是按周、不是按公告发。
- 商业模式没变时，哪怕功能批次很大，最多 +1 minor；一旦触碰「收费」这件事本身，按 major 走。
- **2.3.6 是例外**：它包含订阅 + 支付 + API 加密 + UI 重做，严格按上表应属 minor（甚至可算收费里程碑），
  但已由用户两次确认为 2.3.6。若要严格对齐本规则，需改发 2.4.0（功能批次）或 3.0.0（收费里程碑）。

## 2. 三类文档各管什么

| 文档 | 给谁看 | 内容 | 发版时怎么用 |
| --- | --- | --- | --- |
| `CHANGELOG.md` | 开发者 | 完整流水账，每版一节 | 必须有 `## x.y.z` 条目 |
| `docs/releases/<ver>.md` | 官网 / 镜像 / 运维 | 发版说明：更新内容、产物清单、验收结果 | `--setup` 的 release notes 来源 |
| `docs/releases/<ver>.update.txt` | 用户 | 客户端「发现新版本」弹窗文案 | `release-client.js --changelog-file` 的输入 |

**根目录不再保留 `RELEASE-*.md` / `CHANGELOG-*.txt`**；2026-11-12 已全部迁入 `docs/releases/`。
索引见 [releases/README.md](releases/README.md)。

`.update.txt` 写作要求：

- 只写用户能感知的事，不写内部组件名/密钥/内部路径/接口名；
- 先说「这次对你意味着什么」，再列清单；
- 结尾给「已知问题 / 感谢」；不超过约 60 行。
- `release-check.js` 会粗扫明显内部字样并警告。

## 3. 版本号落点与谁来负责

| 落点 | 谁改 | 命令/说明 |
| --- | --- | --- |
| `src/cpp/kc/version.h` | `set-version.js` | 6 个常量（kUserAgent 也从这里走） |
| `src/cpp/CMakeLists.txt` | `set-version.js` | `project(KunClient VERSION x.y.z)` |
| `src/cpp/resources/app.rc` | `set-version.js` | FILEVERSION / PRODUCTVERSION / FileVersion |
| `_archive/website/src/lib/data.ts` | `set-version.js` | FALLBACK_VERSION（见 §5 何时同步） |
| 线上 `app_settings.version` / `min_client_version` / `download_url` | `release-client.js` | 停 pm2 → 改库 → 起 pm2 |
| 更新包签名 (`*.sig.json`) | `release-client.js` | 需要构建机私钥 `.keys/update-private.pem` |
| `CHANGELOG.md` / `docs/releases/*` | 人工 | 发版说明**先写、再放票** |
| git tag `v<ver>` | 人工 | 验收通过后再打 |

统一入口：`node src/cpp/tools/set-version.js <ver>`（先 `--dry`），
校验入口：`node tools/release-check.js`。

## 4. 发版前置条件

1. 先上服务端、再发客户端。客户端依赖的新 API（如本轮的 AES 报文加密）必须先
   部署并在线上跑通（`optional` 灰度），否则新客户端一上线就会掉线。
2. 签名私钥在构建机：`.keys/update-private.pem` 缺失 = 发不了（客户端 fail-closed，
   宁可不发，也不能让用户下载到无校验的包）。
3. 工作区与本次发版相关的文件干净（别把无关重构带进去）；`dist-static/` 产物与版本号一致。
4. 服务端可被停机改库（`release-client.js` 会停 pm2 写 `app_settings`），维护窗口选低峰。
5. 紧急问题（线上支付/更新挂了）先回滚，不发版。
6. CI 闸门：`tools/ci-local.sh`（构建 + 39 项测试 + 一致性）必须全绿；见 [ci.md](ci.md)。

## 5. 发版流程（2.3.6 按此走）

```bash
# 0) 同步主干，确认在干净基线上动手
#    （注意：本仓库历史上有大量未中的编辑——只提交本次发版涉及的文件）

# 1) 写发布说明和更新弹窗文案（先文档、后版本号）
#    docs/releases/2.3.6.md
#    docs/releases/2.3.6.update.txt
#    CHANGELOG.md 顶部加 ## 2.3.6

# 2) 改版本号（dry-run 看一遍再写）
node src/cpp/tools/set-version.js 2.3.6 --dry
node src/cpp/tools/set-version.js 2.3.6 --no-website   # 预发布：不改官网兜底
node tools/release-check.js                           # 必须无错误

# 3) 构建 + 测试
#    开发/测试构建：ninja -C src/cpp/build-t1
#    单测：ctest --test-dir src/cpp/build-t1 --output-on-failure
#    正式产物：./src/cpp/build-release.sh            # 单文件 + strip + VMP/UPX
#    安装包：见 src/cpp/installer/build-installer.sh

# 4) 产物依赖闭包闸门（两个构建脚本已内置；手动补跑保险）
python tools/check-package-deps.py src/cpp/dist src/cpp/dist-static

# 5) 校验产物（要求 dist-static 里的包与 sig 齐备）
node tools/release-check.js --artifacts

# 6) 弹窗闸门（§6 硬规范；不过 = 不许发版）
node tools/release-popup.js 2.3.6        # 本地格式 + 三处一致
node tools/release-popup.js 2.3.6 --server   # 额外拉线上逐字核对（发布后验收用）

# 7) 发版（先 dry-run 再实发）
node tools/release-client.js --dry-run --setup \
    --changelog-file docs/releases/2.3.6.update.txt
node tools/release-client.js --setup \
    --changelog-file docs/releases/2.3.6.update.txt

# 8) 线上验收（release-client 会打印，再人工过一遍）
#    /api/app/version：version=2.3.6 · updateEnabled=true · setupSha256/setupSig 齐全
#    官网 / 镜像可下载：KunClient-Setup-2.3.6.exe 直链 200
#    更新包签名验签通过（客户端 UpdateService 会在下载后再验一次）

# 9) 官网兜底同步 + 重新构建部署官网（Fallback 只在 /api/app/version 不可达时用）
node src/cpp/tools/set-version.js 2.3.6   # 不带 --no-website
cd _archive/website && npm run build && node ../../../tools/deploy-website.js

# 10) 打 tag（验收通过才打）
git tag -a v2.3.6 -m "KunClient 2.3.6"
git push gitee main --tags
```

顺序原则：**服务端/官网先于客户端**，验收先于 tag，文档先于产物。

## 6. 更新弹窗文案（.update.txt）硬性规范

> 风格对标小米 / HyperOS 系统更新：极简、只讲结果、不讲过程。弹窗是给**用户**看的，不是发版说明。
> 违反任意一条，禁止 tag / 部署。

### 6.1 固定格式

```
本次更新（<版本>，<日期>）：<一句话，≤ 20 字>

【增加】
· <一条，≤ 30 字>
· <…>

【删除】
· <一条，≤ 30 字>

【优化】
· <一条，≤ 30 字>

【修复】
· <一条，≤ 30 字>

【已知问题】
· <一条，≤ 30 字>
```

- 标题行固定「本次更新（<ver>，<日期>）：<一句话>」；
- 只有这五个标签，顺序固定：`【增加】→【删除】→【优化】→【修复】→【已知问题】`；
- 没有的标签不写，不允许出现「其它 / 说明 / 提示 / 备注」之类自创标签；
- 正文每个标签下可以 0 个或多个 `· ` 条目。

### 6.2 字数与行数（硬）

| 项 | 上限 |
|---|---|
| 标题行一句话 | ≤ 20 字 |
| 每条正文 | ≤ 30 字 |
| 全文总行数（含标题行与空行） | ≤ 20 行 |
| 每条总字数（含【】行） | ≤ 500 字 |

### 6.3 内容（硬）

- **只讲结果，不讲原因**：`环境检测默认关闭` ✔　`因为 PIPL 要求用户单独同意所以…` ✘；
- **只讲功能，不讲实现**：`设置新增「界面字体」，选本地 .ttf 即时生效` ✔　`通过 ThemeManager 重放样式…` ✘；
- **只讲用户能感知的事**：未完成的底层重构、迁移脚本版本、内部配置项，不写进弹窗；
- **禁止内部词**：`database.sqlite`、`sigGuard`、`webhookPublicKey`、`envCheckEnabled`、`LegalVersion`、
  `AppSettings v4`、`build-release.sh` 等一律不出现；
- 面向用户：不引用策略文档编号（如「需求 #12」）、不引用开发者昵称；
- 不写「感谢反馈 / 感谢支持」之类套话；不写「升级后请…」操作指引（弹窗不是说明书）。

### 6.4 已知问题（硬）

- 必须有「【已知问题】」块；没有就写 `本次无已知问题`；
- 写真正用户可能踩到的问题，一条 ≤ 30 字；不写「暂无 / 待确认 / 持续优化中」之类虚条目。

### 6.5 反例（禁止入库）

```
【一、欢迎使用订阅】
【二、修复与改进】
本次我们对架构进行了全面重构，引入了全新的 ThemeManager …
```

任意一项出现 → 打回重写。

### 6.6 出口（硬）

- 发布前逐条对照 6.1–6.4 打勾；
- `.update.txt` 的正文必须与服务端 `app_settings.changelog` **逐字一致**；
  官网 `FALLBACK_VERSION.changelog`（`_archive/website/src/lib/data.ts`）也必须**逐字一致**；
- 三处不一致 = 发版未完成。

## 7. 回滚

| 场景 | 怎么做 |
| --- | --- |
| 线上 `app_settings.version` 改错 | 控制台/脚本改回旧版本 +旧 `download_url` +`min_client_version`；旧包还在 `assets/`，不删 |
| 服务端代码出错 | `/www/wwwroot/KunClient-server.bak-<stamp>` → 原子换回 → pm2 重启（参考 `deploy-subscription.js` 的 `--rollback`） |
| 客户端发出去有严重 bug | **没有「一键降级」**：只能发更高版本修复，或抬 `min_client_version` 逼用户升级（等于把有 bug 的旧版本挡在门外） |
| 官网 FALLBACK 改错 | 改回 data.ts 里的版本并重新构建部署；接口正常时用户无感 |
| 签名私钥泄露/丢失 | 旋转密钥、旧 `.sig.json` 全部重签；客户端内置公钥换掉后只能强制升级（这是 fail-closed 的固有代价） |

## 8. 历史事故速查（都是真踩过的坑）

1. **`app.rc` 没人管**：`set-version.js` 上线前是手改 `FILEVERSION`，结果「关于」页与
   资源管理器显示两个版本 → 已纳入脚本，`release-check.js` 硬校验。
2. **`set-version.js` 官网路径写死旧目录**：仓库归档 `_archive/website` 后，官网
   `FALLBACK_VERSION` 静默停在 2.0.4 → 路径已修正，且缺失时会打印警告而非静默。
3. **同一批内容两个版本号**：`RELEASE-2.4.0.md` 实为 2.3.1 的草稿 → 2.4.0 已删除，
   三段版本号 + 打 tag 约定杜绝再占号不发。
4. **签名文件缺失**：客户端 fail-closed 拒绝自动更新 → `release-client.js` 找不到产物
   直接报错；`--setup` 缺安装包也硬失败，不会退回传旧包。
5. **版本闸门锁死用户**：抬 `min_client_version` 前必须确认新版本已在 `/assets` 且可下载，
   否则「既进不来、又升不上」。
6. **更新弹窗文案带内部词/口径不一致**：`release-check.js` 对 `.update.txt` 做粗扫警告。

## 9. 下一个版本：**2.3.6**

本轮已落地但未发布的用户可感知内容（截至 2026-11-12）：

- 订阅系统 + 爱发电支付（月付/年付/兑换码/试用）；
- v2 API 请求/响应体 AES-256-GCM 加密（灰度 `optional`，老客户端明文兼容）；
- 未进入任何已发布 changelog 的 UI 重做内容若在 2.3.6 一并发布，应在
  `docs/releases/2.3.6.update.txt` 中单独说明，不再混用 2.3.5 的事故笔记。

**版本号决定：2.3.6（用户两次确认）** —— 严格按 §1 的口径（major=收费/里程碑、minor=加删功能、patch=修 bug），
这一版同时包含「订阅收费」「加功能」「较大 UI 重做」，更接近 **3.0.0**（收费里程碑）或 **2.4.0**（功能批次）；
patch 号不是它的本来位置。保留 2.3.6 的决定不变，但**按本规范这是一次例外，不是先例**：

- 下一版起，所有版本按 §1 归类：开始收费 = major；加/删功能 = minor；纯修 bug = patch。
- 如果发版前决定把 2.3.6 改发 2.4.0 / 3.0.0，材料（发布说明、tag、产物文件名、线上 app_settings）要一起改名，
  不能只改 version.h。流程见 §5，`set-version.js` / `release-check.js` 会把各落点全部对账。

## 10. 附录：本次整理（2026-11-12）做了什么

- 根目录 `RELEASE-*.md` / `CHANGELOG-*.txt` → `docs/releases/<ver>.{md,update.txt}`；
- 删除 `2.4.0` 两份（实为 2.3.1 草稿，未发布、与 2.3.1 冲突）；
- 补写 `docs/releases/2.3.5.md`（2.3.5 只有 update.txt，没有发版说明）；
- 修复 `set-version.js` 官网路径、增加降级保护；新增 `tools/release-check.js`；
- 修正 `app.rc` 2.3.3 → 2.3.5、官网 `FALLBACK_VERSION` 2.0.4 → 2.3.3（对齐当前线上版本；兜底永远等于线上已发布版本，不等于开发中的版本）；
- `release-client.js` 默认线上地址 kunawa.cn（原 xyz 已失效）；
- 新增 `docs/releases/README.md` 索引。
