# KunClient 1.0.1 免费加固记录

本次没有使用破解或来源不明的 VMP；采用可审计的免费防线。原 `dist-single` 发布包、签名清单及更新清单均未覆盖。

## 本地构建产物

- `dist-hardened/KunClient-1.0.1-hardened.exe`（20.55 MiB，21,549,591 字节）
- SHA-256：`37c9ff40e75d5459306e639a063ec5b33178aa120ff30e89bae31a9513c02c5a`
- `dist-hardened/kun-server-hardened.exe`（8.36 MiB，8,764,928 字节，未做 UPX）
- 服务端 SHA-256：`a1b91533238cf47e7cab39020100c3af42e72401138abfc73778de85b9fb19f6`
- 构建方式：`build-single-beta.ps1 -OutputDir <独立目录> -ArtifactSuffix -hardened`
- 原件 SHA-256：`5fa4b4cb3dac3726fc50da7ed5bc75293c71c5daa4f325ddfa870528ab761285`；其离线更新签名复核有效。

新包**尚未**使用项目的离线发布私钥签名，也没有上传、更新线上清单或部署服务端；服务端产物仅完成本地 Release 构建和进程内契约测试。正式发布前需按项目的离线发布流程签名，并完成服务端配置、数据备份、部署与真机验收。

## 防线与边界

1. **发行优化**：`[profile.release]` 使用 fat LTO、单 codegen unit、移除调试信息和增量信息、启用整数溢出检查，保留 unwind 与既有 UPX 流程。新包主程序经 UPX 压缩后仍带有完整随包工具 ZIP。
2. **内嵌资源完整性**：构建脚本先生成资源 ZIP，计算 SHA-256，再通过 `KUN_EMBED_BUNDLE_SHA256` 编译进 `kun-ui`；启动展开前核对实际 ZIP 字节。构建本次产物的摘要为 `9d7efef51b3d7d585fc1df1f986c6b5f97086e18af3230b5c1abd2c62990b54c`。新旧包 ZIP 内 17 个条目的解压内容哈希一致，归档时间等元数据不同，因此归档哈希不同。该检查保护随包资源，不等同于对主程序自身做防修改签名。
3. **更新清单先验签**：先验证版本、文件名、哈希等字段和 ECDSA P-256 签名，再信任版本/下载地址或写文件；字段限制为单文件名/安全版本字符，避免签名原文歧义。下载前校验清单，下载后继续做 SHA-256 与签名双层校验，失败删除文件且不执行安装。
4. **更新传输边界**：发布源要求 HTTPS（仅本机回环允许 HTTP 做本地测试/开发），拒绝带凭据的源；清单、下载地址必须同源，避免把登录令牌或下载票据带到别的来源。
5. **服务端统一会话判断**：标准 `RequireAuth`、`POST /api/v2/verify`、2FA 复核、版本接口签票共用账号启用/封禁/session_epoch/令牌用途检查。2FA 挑战票据不能作为登录态。版本接口签票前还要通过 v2 请求签名校验，并返回 `Cache-Control: no-store`。
6. **下载票据绑定会话**：下载票据使用域分离 HMAC，绑定有效期、用户 ID、会话 epoch 和资源名，有效期同时不超过 JWT 到期时间。下载时不依赖 Bearer 的安装器仍可使用票据，但服务端每次下载都重查账号状态；账号被踢/停用、票据过期或换了资源名都会拒绝。更新包响应为 `private, no-store`。
7. **驱动下载授权**：`GET /api/v2/packages/drivers` 必须携带有效登录态；返回的 `url` 字段改为绑会话、绑定单个文件的短效票据地址。下载器不持有 Bearer 也可用原有 URL 字段做分段下载；原公开 `/assets/drivers` 路径被阻断。工具包、云端更新清单等既有公开只读资源的访问方式未改。

以上措施不提供 VMP 指令虚拟化、反调试或抗逆向强度，不能替代商业保护。服务端改动需随新版服务端部署才生效，且不应被理解为已部署或已上线。

## 验证摘要

- `cargo test --locked -p kun-app --lib`：175 passed。
- `cargo test --locked -p kun-app --test update_http_e2e`：3 passed（真实内存 HTTP + P-256 临时测试密钥）。
- `cargo test --offline -p kun-ui embedded_bundle`：5 passed；其后 `cargo metadata --locked`/Release 打包通过。
- `cargo test --locked -p kun-server --lib`：3 passed。
- `cargo test --locked -p kun-server --test api_contract`：36 passed，包括 3 项新增的会话、更新票据、驱动授权回归。
- `cargo check --locked -p kun-server --tests`：通过。
- 发布脚本隔离 `KUN_STATE_ROOT` 冒烟：CLI 返回 1.0.1、GUI 启动 10 秒未崩溃、随包工具展开成功。
- 在临时副本篡改 ZIP 数据后复测：日志明确报告内嵌资源 SHA-256 不匹配、拒绝展开，隔离目录没有提取 `adb.exe`。临时副本已删除。

所有测试均使用临时测试密钥/临时数据库与本地回环 HTTP，没有连接生产账户、操作真实设备或部署线上服务。主程序保留了原有 `panic = "unwind"` 设置；本次没有做真实刷机、驱动安装或完整 GUI 功能验收，不能仅凭自动测试宣称所有机型和固件兼容。
