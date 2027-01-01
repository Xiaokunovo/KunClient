# KunClient 1.0.4 发布说明

发布日期：2026-12-26

## 新增与优化（登录窗口 / 订阅提示 / 云端驱动 / 网络优化）

- **登录窗口紧凑版重做**
  - 恢复小巧单栏卡片（372×372），打开即用、输入框回车可直接提交；保留 Key 认证登录入口。
  - **默认不勾选任何选项**（记住登录凭证 / Key 认证登录 / 记住密钥全部为 `false`）。
  - 启动时不再自动回填上次用户名或密钥。
- **删除订阅页面，未订阅改为提示弹窗**
  - 移除订阅页面 `SubscriptionDialog.slint`、设置菜单「订阅」入口、状态栏订阅胶囊及客户端爱发电相关接线。
  - 订阅闸门恢复为“已登录且订阅有效才放行”；未订阅或订阅到期时弹窗提示：`尊敬的用户您还没有订阅无法使用该功能`。
  - 保留 `/api/v2/subscription/me` 权益刷新，服务端 `subscription_enforced=1` 继续生效。
- **新增云端驱动**
  - 云端驱动页改为读取真实云端清单（`GET /api/v2/packages/drivers`），内置 `刷机驱动（第一次刷机必须安装）.exe`（13,716,164 字节）。
  - 支持 8 段并发下载、真实进度条与百分比、下载完成后「运行安装包」（管理员提权启动）、「打开目录」与「刷新列表」。
  - 本地 `kun-server` 资源目录同步补齐 `assets/drivers/刷机驱动（第一次刷机必须安装）.exe`。
- **登录与下载网络优化**
  - 新增 `kun-app::route` 智能选路：并发探测直连源站与 Cloudflare 线路并按延迟择优；某条线路传输失败自动切到另一条重试。
  - API 与下载使用独立连接池和更合理超时；驱动与更新包下载恢复多线程分段（Range）并发。
  - 生产 nginx 对 `www.kunawa.cn` 关闭 `proxy_cache`，修复 `/assets/*.exe` 的 Range 请求被缓存层吞掉的问题（备份：`www.kunawa.cn.conf.bak-pre-speed-20261226`）。
  - 实测（1MB Range 请求）：直连源站 206，约 1.2s / 0.87MB/s；Cloudflare 206，约 5.9s / 0.18MB/s；`/api/v2/site/info` 直连约 215ms，Cloudflare 约 1.62s。

## 修复与改进

- **关闭程序清理所有关联产物**
  - 退出时结束本工具拉起的关联进程：状态目录（cache 展开的 adb / fastboot / scrcpy 等）下的进程、当前进程的直接 CLI 子进程，以及便携目录里的 adb / fastboot / scrcpy；不按镜像名全机强杀，避免误伤用户其它工具。
  - 投屏 scrcpy 进程挂进「父死子亡」作业对象：工具被强杀/崩溃时也会一起结束。
  - 退出时删掉全部日志：`logs/`（会话日志 / scrcpy 日志 / EDL 日志 / shell 错误日志）、`workbench/*.log` 诊断日志、`%TEMP%` 里的 `kun-log-copy-*` / `kunclient-session-*` 临时日志。
  - 顺带清掉旧版遗留在状态目录里的可执行产物：`update/`（旧安装包）与 `root-runtime/`（旧 root 运行库）。
  - 保留账号 / 设置 / 刷机记录 / 预刷备份 / 壁纸等用户数据。
- **重新启动从空白开始**
  - GUI 启动时先把上一轮遗留的日志与旧版运行残留清掉（兜底强杀/崩溃没走退出清理的情况），再开始新的会话日志；不再把上一轮的日志接着追加进同一个文件。
- **操作日志面板**
  - 删掉重复滚动条：std-widgets 的 `ListView` 自带一条滚动条，外面又叠了 `ThinScrollBar` → 现在隐藏控件自带的滚动条，只保留跟随主题的细滚动条（日志区与分区表同步处理）。
  - 修复「强制吸底、无法上滑」：`content-y` 的值域是 `[height - content-height, 0]`（负数，越负越靠底），原判定写成 `content-y >= bottom-y - 2px` 导致 `stick-bottom` 恒为真；改为 `content-y <= bottom-y + 2px`，用户上翻后新日志不再把视图拽回底部，滚回底部才恢复跟随。
- **版本**
  - 工作区版本、Cargo.lock、服务端默认版本号更新为 `1.0.4`。

## 产物

- `dist-single/KunClient-1.0.4.exe`（21,654,039 字节）
- SHA-256：`777a1036130dd620f3410702cf71fd584e5639c02272b457fb916894010e7392`
- 已生成并验证签名清单：`KunClient-1.0.4.exe.sig.json`、`update-manifest.json`、`update-manifest-beta.json`
- 线上已发布：`https://kunawa.cn/api/v2/app/version?channel=beta` 返回 `1.0.4`，`downloadUrl=/assets/KunClient-1.0.4.exe`；旧配置备份 `www.kunawa.cn.conf.bak-pre-speed-20261226`、`database.sqlite.bak-20261226-pre-1.0.4`。

## 验证

- `cargo test --workspace --offline` 全量通过。
- `kun-ui`：单元测试 114 项通过（含清理/日志相关 3 项与 `cloud_driver_tests` 4 项）；`dialog_pages_contract`（含订阅页删除提示弹窗、登录窗默认不勾选、设置菜单）8 项与 `menu_contract` 8 项通过。
- 界面实测（debug 预览 + 隔离状态目录）：日志溢出时只有一条滚动条；滚轮上翻后可停留在历史位置。
- 单文件版（隔离 `KUN_STATE_ROOT`）：`--version` 输出 `1.0.4`；预置旧日志 / `update/` / `root-runtime/` 后启动，启动即清掉旧日志与旧运行残留；正常关窗后 `logs/`、`cache/` 删除，`settings.json` 保留。
- 随包工具正常展开；GUI 启动 10 秒未崩。