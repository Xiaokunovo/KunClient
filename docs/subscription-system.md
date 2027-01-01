# KunClient 订阅系统 —— 设计、接口与运维手册（历史文档）

> 🔴 **已停用（2026-12-04）**：项目已改为**免费版**。账号登录与 JWT 校验照常保留，
> 但订阅/试用/支付/卡密不再参与权益裁决：服务端 `entitlementOf()` 恒返回
> `licensed=true, enforced=false`，客户端闸门只检查是否已登录。
> 本文以下内容仅作为历史数据模型与旧 API 契约的参考，不应再作为现行产品口径或部署依据。
>
> 历史状态：已实现（2026-11-10）。服务端复用 `_archive/server`，客户端改动在 `src/cpp`。

## 1. 产品规则

| 项 | 规则 |
|---|---|
| 模式 | 全功能订阅制：未订阅/过期只能登录与浏览页面，设备与工具动作全部锁定 |
| 套餐 | 月度 ￥28 / 30 天；年度 ￥128 / 365 天（价格以「分」存库：2800 / 12800） |
| 试用 | 7 天，每账号一次，用户显式领取；已有付费订阅或已用过试用不可再领 |
| 续费 | 再次下单或兑换，从 `max(now, 当前到期日)` 起算叠加 |
| 自动续费 | 本版不自动扣款（无商户号/支付方式），`auto_renew` 字段预留 |
| 等级/额度/卡密 | 不再有会员等级与每日次数；旧卡密登录保留并转入订阅 |
| 例外 | 管理员/开发者不受限；`subscription_enforced=0` 紧急回滚；`tool_expire` 全局到期仍生效 |
| 不拦的功能 | 登录/注册、法律声明、客户端自更新、反馈/申诉、日志上传、设置/主题 |

## 2. 数据模型（sql.js / SQLite）

```sql
subscription_plans(code PK, name, price_cents, duration_days, badge, sort, active, created_at)

subscriptions(id PK, user_id, plan_code, status,            -- trialing|active|canceled
              period_start, period_end, auto_renew,
              source,                                      -- order|redeem|admin|trial|legacy|key
              source_id, note, created_at, updated_at)
-- index (user_id, period_end)

subscription_orders(id PK, order_no UNIQUE, user_id, plan_code,
                    amount_cents, currency, status,        -- pending|paid|closed|refunded
                    provider,                              -- sandbox|redeem|admin|wechat|alipay|afdian
                    provider_txn, pay_token UNIQUE, pay_token_expires_at,
                    created_at, paid_at, closed_at, meta)
-- index (user_id, id DESC), (status, created_at)

redeem_codes(id PK, code_hash UNIQUE, code_prefix, plan_code, duration_days,
             status,                                        -- active|used|disabled
             max_uses, used_count, used_by, used_at,
             expires_at, note, created_by, created_at)

subscription_events(id PK, user_id, actor_id, kind, detail, created_at)
```

`users.trial_used_at TEXT` 新增；`users.vip_expire_at / vip_level` 保留作兼容展示与迁移来源。

## 3. 权益裁决

`entitlementOf(user)` 是唯一裁决入口，登录响应、`/profile`、`/subscription/me` 共用：

```json
{
  "licensed": true,
  "reason": "",
  "enforced": true,
  "serverTime": "2026-11-09T12:00:00.000Z",
  "subscription": {
    "status": "active", "planCode": "monthly", "planName": "月度订阅",
    "periodStart": "...", "periodEnd": "...", "daysLeft": 30,
    "source": "order", "autoRenew": false
  },
  "trial": { "enabled": true, "days": 7, "eligible": false, "used": true },
  "isStaff": false,
  "legacy": { "vipExpireAt": "...", "vipLevel": "vip", "vipDaysLeft": 30 }
}
```

判定顺序：`subscription_enforced='0'` → 放行（并下发 `enforced:false`，客户端据此在
没有 `subscription` 块时也放行，UI 显示「订阅校验已关闭」）；管理员 / 开发者（免订阅）→ 放行；有效订阅/试用
（`status ∈ {active,trialing}` 且 `period_end > now`）→ 放行；`tool_expire` 到期
→ 拒绝；否则拒绝并回中文原因。旧字段继续回填，避免旧调用点读不到。

### 4.0 响应外层形状（客户端/控制台都按此解析，且做了兼容容错）

| 接口 | `data` |
|---|---|
| `GET /subscription/plans` | 数组 `[{code,name,priceCents,durationDays,badge,sort}]`（`meta.sandbox` 等在顶层 meta） |
| `GET /subscription/me` | entitlement 平铺对象（含 `licensed`/`enforced`/`subscription`/`trial`） |
| `GET /subscription/orders` | 数组 `[{id,orderNo,planCode,planName,amountCents,status,...}]` |
| `POST /subscription/orders` | 订单对象（含 `payUrl`） |
| `GET /subscription/orders/:id` | 订单对象 |
| `POST /subscription/trial` | `{days, subscription}`（客户端拿到后自动 refresh） |
| `POST /subscription/redeem` | `{subscription, grantedDays}`（客户端自动 refresh） |

> 注意：套餐 code 以服务端种子为准，当前为 `monthly`（30 天）与 `yearly`（365 天）。

## 4. API

统一响应 `{ success, message, data }`；除 `plans` 外均需 `Authorization: Bearer`
与 v2 签名（`SIG_REQUIRED_PATHS`）。控制台走 `/api/...` 由服务端重写到 `/api/v2/...`，
不带签名。

### 4.1 用户端

| 方法/路径 | 说明 |
|---|---|
| `GET /api/v2/subscription/plans` | 公开套餐列表 |
| `GET /api/v2/subscription/me` | 权益 + 试用资格 + 当前订阅 |
| `GET /api/v2/subscription/orders?limit=20` | 我的订单 |
| `POST /api/v2/subscription/orders` `{planCode}` / `{provider?}` | 创建订单（金额服务端算），返回 order + payUrl；`provider` 可选（sandbox|wechat|alipay|afdian），缺省按沙箱开启与各渠道开关自动选择 |
| `GET /api/v2/subscription/orders/:id` | 轮询订单（客户端 2s / 5min） |
| `POST /api/v2/subscription/redeem` `{code}` | 兑换码开通/续期 |
| `POST /api/v2/subscription/trial` | 领取 7 天试用（一次） |

### 4.2 支付（公开，token 即凭证）

| 方法/路径 | 说明 |
|---|---|
| `GET /pay/:token` | 服务端渲染支付页（金额/订单号/倒计时；provider=afdian 渲染「前往爱发电项目页」外部支付按钮，provider=sandbox 渲染沙箱按钮） |
| `POST /api/v2/pay/:token/sandbox` | 沙箱确认；仅 `payment.sandbox=true` 且非 production |
| `POST /api/v2/afdian/webhook` | 爱发电订单通知：`data.type=order` 且 `order.status=2` 时按 `out_trade_no`/`custom_order_id` 命中待支付订单并自动开通；幂等，平台要求返回 `{"ec":200,"em":"ok"}`；配置 `payment.afdian.webhookPublicKey`（PEM）后强制 RSA-SHA256 验签（`sign_str = out_trade_no+user_id+plan_id+total_amount`） |

### 4.3 管理端（Bearer；控制台 rank ≥ 2）

| 方法/路径 | 说明 |
|---|---|
| `GET /api/v2/admin/subscription/stats` | 有效订阅/试用/30 天收入/7 天内到期 |
| `GET /api/v2/admin/subscription/orders?query=&status=` | 订单检索 |
| `POST /api/v2/admin/subscription/grant` `{userId|username, planCode|days, note}` | 人工开通/续期 |
| `POST /api/v2/admin/subscription/revoke` `{userId, reason}` | 撤销权益（退款线下） |
| `GET/PUT /api/v2/admin/subscription/plans[/:code]` | 套餐查看/改名/改价/上下架 |
| `GET/POST /api/v2/admin/subscription/redeem-codes`；`PUT /:id` | 生成（≤100）/列表/停用 |
| `GET /api/v2/admin/subscription/user?ref=` | **仅开发者（rank 3）**：查询任意用户的订阅详情 |
| `POST /api/v2/admin/subscription/set-period` `{ref|userId|username, addDays\|setDays\|periodEnd\|permanent, note?}` | **仅开发者**：直接修改任意用户的订阅到期时间（四种方式只能选一种） |

新增的两个接口用 `developerMiddleware`（仅 `role=developer` 放行），管理员（rank 2）与普通用户
一律 403。控制台入口：用户页（管理 › 用户）每行「改时间」+ 订阅时间列（仅开发者可见），
订阅管理页（管理 › 订阅管理）顶部「用户订阅查询（开发者）」卡片。

错误码：`PLAN_NOT_FOUND / ORDER_NOT_FOUND / ORDER_EXPIRED / ORDER_ALREADY_PAID /
CODE_INVALID / CODE_USED / CODE_DISABLED / TRIAL_ALREADY_USED / TRIAL_NOT_ELIGIBLE /
RATE_LIMITED / PAYMENT_DISABLED`。

## 5. 客户端

### 5.1 模块

- `kc/billing/Entitlement`：权益值类型 + JSON/缓存序列化 + 到期/宽限/回拨判定（纯逻辑）。
- `kc/billing/SubscriptionGate`：线程安全快照；`MembershipService` 与页面动作的最终判断。
- `kc/billing/SubscriptionService`：UI 线程网络/状态层（握手、刷新、下单、轮询、兑换、试用、缓存、6h 定时）。
- `ui/pages/SubscriptionPage`、`ui/dialogs/CheckoutDialog`、`ui/dialogs/SubscriptionUpsellDialog`。
- `kc/auth/MembershipService`：保留全部既有调用点的签名，转发 `SubscriptionGate`。

### 5.2 状态

`licensed = 服务端放行 && status ∈ {trialing, active} && now < periodEnd + 72h`；
`enforced=false` 时服务端已关闭订阅校验，客户端只要 `licensed=true` 就放行（UI 显示
「订阅校验已关闭」）。未登录一律拒绝。本地时钟相对上次记录回退超过 5 分钟 → 判不可信，
要求联网刷新。
缓存 `%LOCALAPPDATA%\KunClientState\subscription.dat`（QSaveFile、XOR+Base64，非加密）；
登出/401 时清除缓存与快照。

### 5.3 闸门覆盖

`MembershipService::ensureAllowed/guardAndConsume/consume` 在 worker 线程可用且无网络。
覆盖：EDL / MTK / Fastboot / 欧加 / 小米 / Payload / 可视刷写 / 批量 / 安卓工具 /
应用管理 / 文件传输 / 投屏 / 命令行 / 云端驱动 /
设备主页快捷操作（重启、解锁 BL、读引导状态、进 EDL）。
UI 外壳 250ms 轮询 `SubscriptionGate::takeBlockedNotice()` 弹订阅引导。
CLI（`--cli`）在动作入口检查缓存权益，失败输出 `LICENSE_REQUIRED`；
CI/排障用 `KC_SKIP_LICENSE=1` 放行（UI 测试也注入该变量）。

## 6. 部署与运行

```bash
cd _archive/server
npm install
# 临时/本地环境（不要复用生产库）
DB_PATH=.runtime/sub-demo.sqlite PORT=3100 JWT_SECRET=$(openssl rand -hex 32) \
MAIL_DISABLE=1 ADMIN_USER=admin ADMIN_PASS='change-me' \
PUBLIC_URL=http://127.0.0.1:3100 node server.js
```

生产要求：`PUBLIC_URL` 必须是 HTTPS 公网地址；`payment.sandbox=false`；
真实支付商户证书只放 `config.local.json`（已 gitignore）；`payment.afdian.enabled=true`
时走爱发电众筹（`payment.afdian.campaignId` / `campaignUrl`）；在爱发电开发者后台把通知地址
配成 `https://你的域名/api/v2/afdian/webhook`，并把 Webhook 公钥填入
`payment.afdian.webhookPublicKey`（PEM）以强制验签；首次启动自动建表、
种套餐、迁移 VIP/卡密；`min_client_version` 必须在本版发布时提升，强制旧客户端更新。

客户端连本地服务：`KUNCLIENT_SERVER_URL=http://127.0.0.1:3100`（客户端只允许回环/内网
http，远程必须 https）。

## 7. 运维

- **生成兑换码**：控制台 → 管理 → 订阅管理 → 生成兑换码；明文只显示一次，列表只显示前缀。
- **人工开通**（线下收款）：同一页面按用户名/ID 开通，写审计事件；撤销同理。
- **改价**：订阅管理 → 套餐；只影响新订单，历史订单金额不变。
- **紧急回滚**：运营 → 订阅开关（`subscription_enforced=0`）立即全放行；
  客户端仍显示状态，但闸门放行。
- **对账**：订单状态 `paid` + 订阅期 `source` 可追溯；退款线下处理后在后台撤销权益。
- **常见问题**：
  - 用户升级后仍被锁：确认已登录、`/subscription/me` 的 `licensed`、本地缓存时间；
    系统时钟回拨会触发保守判定，联网刷新一次即可。
  - 支付页打不开：检查 `PUBLIC_URL` 与客户端代理；沙箱开关是否在非生产环境。
  - 兑换码提示已使用：每码一次；后台可查 `used_by/used_at`。

## 8. 测试

```bash
# 服务端端到端（临时库 + 随机端口；当前 113 PASS / 0 FAIL，有 FAIL 时退出码非 0）
cd _archive/server && npm install && node tools/test-subscription.js

# 客户端
export PATH="/e/msys64/mingw64/bin:$PATH"
cd src/cpp
cmake --regenerate-during-build -S . -B build-t1
ninja -C build-t1
/e/msys64/mingw64/bin/ctest.exe --test-dir build-t1 --output-on-failure
```

必测：套餐/试用一次/下单→沙箱支付→权益生效/叠加续期/兑换码一次/人工开通撤销/
迁移/到期/免订阅豁免/沙箱关闭；客户端解析/到期/宽限/回拨/缓存/闸门状态；
UI 冒烟导航与状态栏订阅读数。
## 9. 本次验收记录（2026-11-10 / 11）

- 服务端：`node tools/test-subscription.js` → **173 PASS / 0 FAIL**（含沙箱关闭、爱发电真实
  支付通道（下单 provider=afdian → 支付页跳转爱发电 → 管理员确认支付 → 订阅开通；Webhook 回调
  `status=2` 自动命中 `custom_order_id` 并开通，重复回调幂等；错误签名拒绝 / 正确签名放行 /
  实付低于订单金额不开通）、后台清理（删订单 / 删已使用兑换码 / 永久订阅人工发放与撤销）、
  API 报文体 AES-256-GCM 加密（加密 GET/POST、GCM 篡改拒绝、optional 兼容、enforce 开关）、
  迁移幂等、`subscription_enforced` 回滚且 `entitlement.enforced=false`）。**v2 报文加密协议与上线记录见 [api-encryption.md](api-encryption.md)**。
- 客户端：`ninja -C build-t1` 全量构建通过；`ctest --timeout 180` → **42/42 通过**
  （其中 `subscription-tests` 21 个用例：解析/到期/宽限/回拨/缓存/闸门/回滚/MembershipService）。
- 客户端 GUI（本地 server + 真实登录态）：`--subscription-dialog --dump-ui shell` 输出
  「订阅中 / 月度订阅 / 剩余 5 天 / ￥28 / ￥128 / 兑换码 / 订单」；
  状态栏右下角 `--dump-ui shell` 输出「订阅 · 2 天」「免订阅 · 不受限」「已过期 · 去续费」。
- 控制台：`/console/#/subscription` 与 `#/admin/subscriptions` 无 JS 报错；
  管理员页实际生成兑换码成功（POST /admin/subscription/redeem-codes → 列表刷新）。
- CLI：`--cli` 的受保护命令在无权益时输出 `{"code":"LICENSE_REQUIRED"}`；
  放入真实登录态 + 订阅缓存后放行。
- 截图：`tmp/sub-page.png`（未登录）、`tmp/sub-page-active.png`（已订阅）、
  `tmp/dump-shell.txt`（状态栏读数清单）。

## 10. 爱发电（Afdian）支付通道 —— 线上现行方案

> 2026-11-11 上线。这是**当前唯一真实收款通道**；微信/支付宝仍只有配置位。

### 10.1 支付闭环（Webhook 自动确认 + 人工兜底）

爱发电没有面向第三方的「创建订单」API，它的形态是**创作者主页 / 众筹项目页**：
用户自己去爱发电付款，钱进创作者余额。当前闭环：

```
客户端下单 → 服务端建订单(pending, provider=afdian)
        → 支付页「前往爱发电」链接携带 custom_order_id=<orderNo>
        → 用户在爱发电付款
        → 爱发电 Webhook 推送 status=2
        → 服务端按 custom_order_id / out_trade_no 命中待支付订单
        → activate()：订阅立即开通 / 续期叠加（幂等）
```

Webhook 漏推、用户没从本站链接进入、或订单对不上时，管理员可在控制台手动确认兜底
（见 10.3）。

### 10.2 配置

`config.local.json`（已 gitignore，只放服务器）：

```json
{
  "subscription": { "enabled": true, "enforced": true, "trial_days": 7, "trial_enabled": true },
  "payment": {
    "sandbox": false,
    "currency": "CNY",
    "order_ttl_minutes": 15,
    "afdian": {
      "enabled": true,
      "campaignId": "",
      "campaignUrl": "https://afdian.com/a/<你的爱发电用户名>",
      "notifyUrl": "https://kunawa.cn/api/v2/afdian/webhook",
      "webhookPublicKey": "-----BEGIN PUBLIC KEY-----\n<爱发电开发者后台提供的公钥>\n-----END PUBLIC KEY-----"
    }
  }
}
```

要点：
- `campaignUrl` 填**完整项目页链接**（或填 `campaignId` 由服务端拼）；
- `sandbox` 生产**必须 false** —— 开着等于任何人可白嫖开通；
- 爱发电开发者后台 → Webhook 通知地址填 `https://kunawa.cn/api/v2/afdian/webhook`；
- `webhookPublicKey` 填爱发电提供的 PEM 公钥（JSON 字符串内用 `\n` 表示换行）。
  配置后强制 RSA-SHA256 验签；留空则跳过验签，仅限本地测试；
- 改完必须 `pm2 restart KunClient-server`，且文件属主保持 `www:www`（见 10.4）。

### 10.3 到账与补单（日常操作）

**自动**：爱发电 Webhook 命中订单后立即置为 `paid` 并开通/续期，控制台订单列表
可见 `provider=afdian`、`providerTxn=爱发电订单号`；重复推送幂等，不会重复加天数。
自动开通前会校验实付金额不低于订单金额；不足则**保持待支付**并写 pm2 日志，等人工核对。

**手动兜底**：Webhook 漏推或用户未携带 `custom_order_id` 时，

1. 控制台 → 管理 → 订阅管理 → 订单检索，筛选「待支付」；
2. 与爱发电后台到账记录对账（订单号 `S<时间戳><随机>` 记在备注里最稳）；
3. 点「确认支付」→ 订阅自动开通/叠加，写 `subscription_events` 审计。

对不上账时**先别点确认**：撤销权益只能冲正，不会退款（退款在爱发电后台操作）。

### 10.4 已在生产验证的坑

| 坑 | 现象 | 处理 |
|---|---|---|
| 配置属主被改成 root | 进程仍用旧配置（sandbox=true / afdian=false），但 `node -e require('./config')` 显示新值 | 脚本以 root 写文件后 `chown www:www` + `chmod 600` |
| 改了配置没重启 | `pm2 restart` 前 `meta.afdian` 仍是 false | 每次改 `config.local.json` 都重启 |
| 客户端探针 1.6s 太短 | 连公网时套餐卡显示「套餐暂时没加载出来」 | `KC_DUMP_UI_DELAY_MS=9000`（默认已放宽到 6s） |
| 沙箱端点残留 | 生产还能调 `/api/v2/pay/:token/sandbox` | `payment.sandbox=false` 时返回 403 `PAYMENT_DISABLED`（已验证） |

### 10.5 部署与回滚

```bash
# 本地准备发布包（server.js/subscription.js/config.js/package.json/console/）
node tools/deploy-subscription.js --dry-run   # 上传 + 校验，不切换
node tools/deploy-subscription.js             # 备份 DB → 构建新目录 → 原子切换 → 重启 → 探测
node tools/deploy-subscription.js --rollback  # 回滚到最近一次 *.bak-*
```

部署脚本特性：tar 包 sha256 双端校验；新目录里**保留** `node_modules/assets/database.sqlite/config.local.json/.runtime/client-logs`；
切换前自动备份 `database.sqlite.bak-<时间戳>`；旧版本整目录保留为 `KunClient-server.bak-<时间戳>`。

### 10.6 上线验收记录（2026-11-11，生产 kunawa.cn）

- 迁移：`[订阅] 已迁移 4 个历史 VIP 账号为订阅（source=legacy）`，真实用户 114 个未受影响；
- 公开接口：`/api/subscription/plans` 200（monthly 2800/30、yearly 12800/365，`afdian:true`）；
- 签名接口：无签名访问 `/api/v2/subscription/me` → 401 `SIG_REQUIRED`；
- 更新链路未被回退：`/api/app/version` 仍下发 `sha256/sig/setupSha256/setupSig`（保留 11-07 修复）；
- 订单闭环：下单 → `provider=afdian` → 支付页含「前往爱发电」、无沙箱按钮 → 管理员确认 → 用户 `licensed=true`、`daysLeft=30`；
- Webhook：`POST https://kunawa.cn/api/v2/afdian/webhook` 返回 `{"ec":200,"em":"ok"}`；
  生产已配置公钥，伪造签名返回 `{"ec":400005,"em":"sign validation failed"}`；
  本地 E2E 用临时 RSA 密钥对验证「错误签名拒绝 / 正确签名开通 / 重复推送幂等」；
- 安全：生产调用沙箱确认端点 → 403 `PAYMENT_DISABLED`；
- 控制台：`/console/` 200，`views/subscription.js`、`views/admin/subscriptions.js` 均 200；
- 客户端：`--sig-check` 返回业务 400（签名已通过），订阅操作窗显示「试用中 / 到期 2026-11-18 / ￥28 / ￥128」。

### 10.7 2026-12-29：爱发电「兑换码核销」订单 & 无法自动开通时自动补发兑换码

**问题**：用爱发电「兑换码」核销的订单，webhook 里的 `total_amount` 恒为 `"0.00"`
（爱发电官方口径：*真实付款金额，如有兑换码，则为 0.00*），订单原价在
`show_amount`（如 `"38.00"`）与 `sku_detail[0].price`，`redeem_id` 非空。
旧逻辑只看 `total_amount` → 38 元订单被记成 0 元：金额校验不通过、不自动开通，
控制台「待认领」显示 ¥0.00，用户看到「订单不匹配 / 付款 38 显示 0」。
另外，客户端先下单（`S…`）再去爱发电付款时，webhook 带不回 `custom_order_id`，
原订单一直 pending；没写备注又认不到账号的订单只能干等人工绑定。

**修复（server/subscription.js）**：
- `afdianOrderValue(order)` 统一订单价值口径：实付 > 0 用 `total_amount`；
  实付 0 且 `redeem_id` 非空 → 用 `show_amount`（缺省 `sku_detail[0].price`）。
  自动开通的金额校验、套餐选择、`afdian_paid_orders.amount_cents`、
  `subscription_orders.amount_cents` 全部用它（订单显示 ¥38.00，不再是 ¥0.00）。
- 认人顺序增加：未绑定/备注没命中时，再用爱发电订单里的买家昵称 `order.user_name`
  （= 平台用户名/邮箱，或用户绑定过的爱发电昵称）匹配（`resolved.via='afdian_name'`）。
- 已认出账号且该用户有一笔**同档位 pending 爱发电订单**（`S…`）→ 直接把原订单
  `markOrderPaid` 并把金额改成实付/面值，不再另开 `AFD-…` 新单（订单对得上）。
- 启动迁移：`afdian_paid_orders` 补列 `redeem_code_id / redeem_code /
  delivery_status / delivery_error`；并把「amount_cents=0 且 unclaimed」的旧订单
  按 `raw` 里的原始 payload 重算补成原价（只补未认领，不碰已认领/已作废）。

**无法自动开通（认不到账号）→ 自动补发兑换码并私信买家**：
1. `afdianEnsureFallbackCode()` 按订单价值选套餐、生成一次性兑换码
   （`redeem_codes`，`max_uses=1`，备注 `爱发电订单 <单号> 自动补发兑换码`）；
2. 调爱发电开放 API `POST /api/open/send-msg` 私信买家（`recipient = order.user_id`），
   内容含订单号、套餐、天数、金额、兑换码与兑换入口；
   凭据来自 `config.local.json` 的 `payment.afdian.apiUserId / apiToken`
   （或环境变量 `PAYMENT_AFDIAN_API_USER_ID / PAYMENT_AFDIAN_API_TOKEN`，`apiBase` 默认 `https://afdian.com`）；
   没配 Token 时 `delivery_status=unconfigured`，兑换码照样生成并显示在控制台可复制；
3. `delivery_status`：`sent` / `unconfigured` / `failed`（`delivery_error` 记原因）；
4. 同一订单重复推送复用已生成的兑换码，不会重复发码；
5. 买家在客户端「兑换码」兑换成功 → 顺带把那笔爱发电订单置为 `claimed`
   （`afdianSettleByRedeemCode`）；「凭订单号认领」/ 管理员「绑定」遇到已有补发码时
   直接核销该码（`consumeRedeemCode`），不会双发；管理员另选套餐绑定时旧码自动停用；
6. 控制台「待认领」列表新增「自动补发兑换码」列（码 + 发送状态 + 「重发私信」按钮，
   接口 `POST /api/v2/admin/subscription/afdian-orders/:no/resend-code`）。

E2E：`_archive/server/tools/test-subscription.js` 阶段 18 / 18b 覆盖
（兑换码订单 0 元支付 → 记录 38 元并补发码 + 假爱发电 API 验签收私信 → 兑换后订单变已认领；
S… 原订单匹配改金额为 38；买家昵称=用户名自动认人；未配 Token 时凭订单号认领核销补发码）。

### 10.8 2026-12-29（续）：没自动到账一律走兑换码 + 自动对账补单

原则：**能自动开通就自动开通；任何原因没自动开通，都必须自动给用户兑换码（并私信），不能让人干等。**

- **全路径兜底**：`afdianFallbackOrUnclaimed()` 成为唯一兜底入口，以下情况都会落到
  「待认领 + 自动生成/复用兑换码 + 私信买家」：
  ① 认不到账号；② 原订单金额对不上（但实付够另一个套餐价，如下错档位）；
  ③ `afdianGrantTo` 开通失败或抛异常；④ `afdianHandleNotifyVerified` 处理过程任何异常（最外层 try/catch）。
  兑换码仍要过 `afdianFallbackPlan` 门槛（订单价值 ≥ 套餐标价，防 0.01 元白嫖）。
- **防重发 / 防双发**：`afdianEnsureFallbackCode` 对已 `sent` 的订单默认不再发私信
  （爱发电重复推送、定时对账都不会骚扰买家），只有管理端「重发私信」传 `force:true` 才重发；
  之前补发过码的订单后来认出账号 → 直接核销**同一个码**并置 `claimed`，不重复开通。
  管理员已 `rejected` 的订单重复推送不再复活。
- **私信自动重试**：`afdian_paid_orders.delivery_attempts`（启动 ALTER 补列），后台每 5 分钟
  重试 `pending / failed / 后来才配 Token 的 unconfigured` 且次数 < 8 的补发码私信。
- **自动对账补单（防 Webhook 掉单）**：后台每 3 分钟用爱发电开放 API
  `POST /api/open/query-order` 拉最近 3 天订单，已支付（status=2）但没入库的按同一套逻辑补入账/补发码；
  纯打赏（无方案标题/商品）跳过，`claimed / rejected` 跳过，已发过码的只在能认出账号时补核销。
  管理端 `POST /api/v2/admin/subscription/afdian-orders/sync`，控制台「待认领」卡片右上
  「同步爱发电订单」按钮可手动触发（返回 `{checked, processed, skipped}`）。
  后台任务可用环境变量 `SUBSCRIPTION_AFDIAN_JOBS=0` 关闭；启动 25 秒后跑首轮。
- **生产凭据**：`config.local.json` 的 `payment.afdian.apiUserId / apiToken` 已配置，
  实测 `ping` 返回 `ec=200 pong`、`send-msg` 发送成功；Token 只存服务器（文件 600），不入仓库。
- **运维注意**：服务端用 sql.js（整库在内存，`saveDb()` 整文件覆盖）。**不要在服务运行时用
  sqlite3 CLI 直接改库**（会被内存里的旧状态覆盖回去）；要么走 API，要么改完立刻 `pm2 restart`。

E2E 新增：重复推送不重发私信；`query-order` 掉单 → 管理端同步接口补入账 38 元 + 自动发码 + 私信成功；
重复同步幂等（阶段 18 共 209 PASS；其余 16 项 FAIL 为既有试用/站点链接用例，与本次无关）。

## 11. 客户端订阅形态（2026-11 改版）

用户要求：**删掉订阅页**，把剩余时间放到**右下角并实时更新**，免订阅（管理员 / 开发者）不再显示倒计时。

### 11.1 现在的形态

| 位置 | 内容 | 行为 |
|---|---|---|
| 状态栏右下角 | `订阅 · 2 天` / `试用 · 03:41` / `已过期 · 去续费` / `免订阅 · 不受限` / `未订阅 · 去开通` / `未登录 · 订阅 -` | 每秒重算；点击弹订阅操作窗（未登录先登录） |
| `SubscriptionDialog` | 状态卡 + 月/年套餐卡 + 试用 + 兑换码 + 订单 + 说明 | 由右下角读数或设置页「管理订阅」打开 |
| 设置页账号卡 | 订阅状态行 + 「管理订阅」 | 同上（按名字调用 `openSubscriptionDialog`） |
| `ui/pages/SubscriptionPage` | **已删除** | 侧栏不再有「订阅」页 |

倒计时分档：>1 天显示「N 天」；最后一天显示 `h:mm`；跨过 `period_end` 立刻变成
「已过期 · 去续费」（以剩余量为准，不看服务端 status，避免出现「订阅中 · 已到期」）。
最后 3 天转警告色（`Tone::Warn`）。「免订阅」档（`isStaff`）不显示倒计时。

### 11.2 为什么仍然保留一个弹窗

删页面不等于删功能：续费 / 兑换 / 试用 / 订单必须仍可达，否则用户付费后没有续期入口。
弹窗承载的是「操作」，状态栏承载的是「状态」——两者职责分开，页面就不再需要。

### 11.3 文案口径

`isStaff`（管理员 / 开发者）在客户端、控制台、文档里统一显示 **免订阅**：
状态药丸「免订阅」、说明「免订阅，不受限制 / 免订阅，全部功能可用」、各处不再带「作者 / 员工」字样。
内部字段名仍是 `isStaff`（服务端契约，不改）。

### 11.4 探针

```bash
# 状态栏右下角读数（含免订阅 / 过期 / 倒计时各档）
KunClient.exe --dump-ui shell
# 订阅操作窗内容（续费/兑换/订单是否还在）
KunClient.exe --subscription-dialog --dump-ui shell
```

## 12. 果仔支付 / 彩虹易支付 V1（MD5）接入（2026-12-29）

收款平台：`https://pay.lnnwxhn.cn`（果仔支付，彩虹易支付 V1 MD5 体系）。商户 `pid=1004` 与 MD5 密钥只写生产 `config.local.json` 的 `payment.epay`，不入仓库。

### 12.1 配置

```json
"epay": {
  "enabled": true,
  "baseUrl": "https://pay.lnnwxhn.cn",
  "pid": "1004",
  "key": "<商户 MD5 密钥，仅 config.local.json>",
  "channels": ["alipay", "wxpay"],
  "notifyUrl": "",
  "returnUrl": ""
}
```

`config.js` 已内置 `payment.epay` 默认值并做深合并；支持环境变量 `PAYMENT_EPAY_ENABLED / PAYMENT_EPAY_BASE_URL / PAYMENT_EPAY_PID / PAYMENT_EPAY_KEY`（测试/临时切换用）。`notifyUrl` / `returnUrl` 留空分别为 `{publicUrl}/api/v2/payment/epay/notify` 与 `{publicUrl}/pay/epay/return`。

### 12.2 流程

1. 用户控制台「我的订阅」点套餐卡片「立即支付（支付宝 / 微信）」→ `POST /api/v2/subscription/orders {planCode, provider:"epay"}`（未指定 provider 时 `defaultProvider()` 优先 epay）。
2. 打开 `payUrl = {publicUrl}/pay/{token}`：支付页渲染支付宝 / 微信两个按钮，链接为签名后的 `{base}/submit.php?pid=&type=&out_trade_no=&notify_url=&return_url=&name=&money=&sign=&sign_type=MD5`。
3. 付款完成后：果仔支付异步 GET 通知 `/api/v2/payment/epay/notify` → 验签（MD5，参数去 sign/sign_type/空值按 key ASCII 排序拼 a=b&c 接密钥）→ 校验 pid/trade_status=TRADE_SUCCESS/金额分毫一致 → `markOrderPaid(order,'epay',trade_no)`；成功回纯文本 `success`，其他回 `fail`。重复通知幂等；已关闭但实付的订单会先复活为 pending 再开通。
4. 回跳页 `/pay/epay/return` 不信任 URL 参数：若订单仍非 paid 会主动 `api.php?act=order&pid=&key=&out_trade_no=` 查单，确认已支付且金额一致就补入账。
5. 后台任务（`SUBSCRIPTION_EPAY_JOBS=0` 可关）：启动 20s 后及每 2 分钟对最近 24h 的 `epay` pending/closed 订单查单补入账（掉通知兜底）。
6. 支付页 JS 每 3 秒轮询 `GET /api/v2/pay/:token/status`，订单 paid 后自动刷新。控制台 `usub.buy` 也会轮询订单状态并自动刷新订阅页。
7. 爱发电保持 enabled 作为备用通道（旧链接/兜底兑换码逻辑不变）；控制台套餐卡片同时保留「去爱发电开通」。

### 12.3 代码位置

- `_archive/server/subscription.js`：`epayCfg/epayEnabled/epaySign/epayVerify/epaySubmitUrl/epayQueryOrder/epayApplyQueryPaid/epayHandleNotify/epayReconcileOrders`；路由 `/api/v2/payment/epay/notify`（GET/POST）、`/pay/epay/return`、`/api/v2/pay/:token/status`；`renderPayPage` 增加 epay 按钮与轮询。
- `_archive/server/console/console.js`：套餐卡片「立即支付（支付宝 / 微信）」按钮 `data-act="usub.buy"`；渠道显示「在线支付」。
- 部署脚本：`tmp/deploy-subscription-redeem-fix.js`；配置脚本：`tmp/apply-epay-config.js`（写入 `payment.epay`，备份 config.local.json，重启并探测 `/api.php?act=order` 返回 code=-1 验证密钥有效）。
- 测试：`tools/test-subscription.js` 阶段 18c（phase4d），覆盖率收银台链接参数+签名、坏签名/金额不符/非成功状态拒单、正确通知开通、重复通知幂等、回跳查单补单、查单金额不符防白嫖、未知订单 fail（33 项全 PASS；整体 242 PASS / 16 既有 FAIL）。
