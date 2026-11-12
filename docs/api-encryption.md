# KunClient v2 API 报文体加密（2026-11）

## 目标与边界

- 所有客户端 v2 业务接口的**请求体、响应体**用 AES-256-GCM 加密，防止抓包直接看到订阅、登录、兑换、上报等内容。
- 签名（HMAC-SHA256）保留不变；**签名覆盖加密后的原始报文**，不是明文 JSON。
- 公开接口 / 控制台 / 官网 / 支付页 / Webhook 保持明文，不受影响。
- 灰度：`optional`（默认）兼容旧客户端；全部客户端升级后才能切 `enforce`。

## 协议（server.js `apiEncGuard` ↔ `kc::net::ApiClient` 逐字对应）

1. `POST /api/v2/client/handshake`（公开、明文）响应：

```json
{
  "success": true,
  "data": {
    "sid": "...",
    "secret": "...64 位 hex...",
    "expiresIn": 86400,
    "serverTime": 1760000000000,
    "enc": { "alg": "A256GCM", "v": 1, "required": false }
  }
}
```

没有 `enc` 字段的服务端 = 旧版本，客户端自动保持明文。

2. 密钥派生（双向，互不复用）：

```
ikm    = hex 解码后的 secret（32 字节）
salt   = sid（UTF-8）
c2s    = HKDF-SHA256(ikm, salt, "kunclient-enc-v1/c2s", 32)   // 请求方向
s2c    = HKDF-SHA256(ikm, salt, "kunclient-enc-v1/s2c", 32)   // 响应方向
AAD    = "KunClient-ENC-v1"（固定域分离串）
```

3. 请求（POST/PUT/PATCH/DELETE）：

```
X-Enc: A256GCM
X-Enc-V: 1
X-Sig-Sid / X-Sig-Ts / X-Sig-Nonce / X-Sig   （不变；bodyHash 用密文原始字节算）
Content-Type: application/json

{ "enc": "A256GCM", "v": 1,
  "iv":   "base64(12 字节随机 IV)",
  "data": "base64(ciphertext || 16 字节 GCM tag)" }
```

GET/HEAD：无请求体，只带 `X-Enc` 头，表示「响应也要加密」。

4. 响应（仅本请求被加密时）：

```
X-Enc: A256GCM
{ "enc": "A256GCM", "v": 1, "iv": "...", "data": "..." }
```

明文 JSON / HTML / 二进制响应不含 `enc` 字段，客户端原样返回。

5. 错误：

| 场景 | HTTP | code |
| --- | --- | --- |
| 密文篡改 / GCM 校验失败 | 400 | `ENC_INVALID` |
| 带 X-Enc 但会话无效 / 未验签 | 401 | `ENC_SESSION` |
| enforce 下未加密的非公开请求 | 426 | `ENC_REQUIRED` |
| 服务端内部加解密失败 | 500 | `ENC_SERVER` |

## 公开白名单（enforce 下仍明文）

`/api/v2/client/handshake`、`/api/v2/app/version`、`/api/v2/health`、`/api/v2/site/info`、
`/api/v2/announcement`、`/api/v2/subscription/plans`、`/api/v2/afdian/webhook`、
`/api/v2/app/download/*`、`/api/v2/packages/*`、`/api/v2/tools/*`、`/api/v2/loaders/*`、`/api/v2/pay/*`。

`req.v1Rewritten`（控制台 / 官网 / 1.1.4.0）整体跳过加密层。

## 灰度与切换

```
API_ENC_MODE=optional   # 默认：带 X-Enc 才加解密；旧客户端明文照常
API_ENC_MODE=enforce    # 强制：非公开 v2 业务接口未带 X-Enc → 426 ENC_REQUIRED
API_ENC_MODE=off        # 关闭：握手不再宣告 enc，客户端退回明文
```

或在 `config.json` / `config.local.json` 写：

```json
{ "enc": { "mode": "optional" } }
```

切换 `enforce` 前必须确认线上主要客户端已是带加密的新版本，否则全部掉线。

## 验证记录（2026-11-12）

- 服务端 E2E：`node tools/test-subscription.js` → **173 PASS / 0 FAIL**（含加密 GET/POST、GCM 篡改拒绝、optional 明文兼容、公开接口明文、enforce 426 / 加密放行 / v1 明文放行）。
- 客户端：`kc-subscription-tests` **24/24 通过**（RFC 5869 HKDF-SHA256 向量、NIST AES-256-GCM 向量、篡改 / 错 AAD / 错密钥拒绝）。
- 线上 `kunawa.cn`：握手宣告 `enc={alg:A256GCM,v:1,required:false}`；加密 `/api/v2/subscription/me` 返回 GCM 信封（401 `NO_TOKEN` 业务错误内层正确）；签名明文 v2 正常（401 `NO_TOKEN`）；`/api/subscription/plans`、`/api/subscription/me`（v1）保持明文；`[启动] API 报文体加密: optional`。
- 线上部署：`/www/wwwroot/KunClient-server` 原子切换，旧版保留为 `KunClient-server.bak-20261112103717`。
- 回滚：`API_ENC_MODE=off` 或 `node tools/deploy-subscription.js --rollback`。

## 客户端接入点

- `src/cpp/kc/security/AesGcm.{h,cpp}`：CNG 实现（AES-256-GCM、HKDF-SHA256）。
- `src/cpp/kc/net/ApiClient.{h,cpp}`：握手协商 `enc`、派生双向子密钥；POST 先加密再签名；响应自动解密；`X-Enc` 仅在握手宣告能力时下发。
- 当前仓库客户端尚未发布；已发行下载本（2.4.x）不会带 `X-Enc`，线上必须保持 `optional` 直到新版本覆盖。

## 遗留

- 爱发电 Webhook 通知地址仍需在维护结束后配置（`https://kunawa.cn/api/v2/afdian/webhook`），与本次加密无关，Webhook 必须保持公开明文。
- 全量客户端发版后，再把 `API_ENC_MODE` 切为 `enforce` 并在服务端启动日志确认。
