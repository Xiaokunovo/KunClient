# 官网人机检测（2026-12-27）

注册 / 登录 / 发验证码 / 找回密码在真正处理请求之前，先过一道自托管的图形人机验证。
无第三方服务、无新 npm 依赖，全部逻辑在 `_archive/server/lib/humanCheck.js`（约 700 行）。

## 覆盖的服务端端点（官网 v1 通道 + `app:'console'` 声明）

| 端点 | 用途 | 人机 purpose |
| --- | --- | --- |
| `POST /api/register`（= v2 register） | 用户名密码注册 | `register` |
| `POST /api/auth/code-register` | 邮箱验证码注册 | `register` |
| `POST /api/login`（= v2 login） | 用户名密码登录 | `login` |
| `POST /api/auth/code-login` | 邮箱验证码登录 | `login` |
| `POST /api/auth/send-code` | 发送邮箱验证码 | 同请求的 `type` |
| `POST /api/auth/reset-password` | 找回密码 | `reset` |

**不受影响的通道**：Rust / C++ 客户端走 `/api/v2/*` 且带请求签名（无 `v1Rewritten`、
body 不声明 `app:'console'`），闸门直接放行 —— 已有集成测试覆盖（`tools/selftest-human-check.js`）。

## 工作方式

1. 前端 `GET /api/auth/captcha?purpose=login|register|reset` 取题：
   响应 `{ id, image }`，`image` 是 168×56 PNG 的 data URI（5 位字符，去 0/O/1/I）。
   答案只在服务端内存里以 SHA-256 摘要存在，不落库、不进日志、不进响应。
2. 提交时附带 `captchaId + captchaAnswer`（或见下方票据）。一题**一次性**、3 分钟过期、
   绑定 IP 与用途；答错即作废，必须换新题。
3. 发验证码成功后，服务端给官网通道签发 10 分钟「已验证票据」`humanTicket`：
   同一用途随后的登录 / 注册 / 重置自动改用它，界面上显示「已通过」，不用连做两张图。
4. 任何提交失败（含密码错误）都会消费掉本次题 / 票 —— 控制台前端在失败后自动换新题。

## 限流叠加

| 限制 | 值 |
| --- | --- |
| 取题 `captchaIssueLimiter` | 120 次 / 10 分钟 / IP |
| 验证失败 `captchaFailLimiter` | 30 次 / 10 分钟 / IP（成功退款） |
| 原有注册 / 登录 / 发码限流 | 保持不变，闸门在前、额度在后 |

## 部署注意

- **`deploy-server.js` 现在打包两个文件**：`server.js` + `lib/humanCheck.js`
  （先放 lib 再换 server.js，中途失败线上仍是旧组合；`--rollback` 两个一起回滚）。
  直接手动上传 server.js 而不带 lib 会导致重启后 `require` 失败、服务起不来。
- 控制台三件套（`console/index.html` / `console.js` / `console.css`）照常走 `deploy-console.js`。
- 若控制台被指向没有该端点的后端（如 Rust 版 kun-server），前端取题 404 后会
  显示「人机验证服务不可用，可直接继续」并放行提交 —— 拦截责任在后端，前端只做体验。

## 自测

```powershell
cd E:\flashtool\tools
node selftest-human-check.js   # 42 项断言：状态机单元测试 + 真实 HTTP 集成测试
```
