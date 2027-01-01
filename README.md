# KunClient

安卓设备刷机工具 —— **C++20 / Qt6** 桌面客户端 + 服务端 + 官网。

支持高通 **EDL 9008 / Fastboot / ADB** 与联发科 **MTK BROM** 两套底层协议，
欧加 / 小米线刷，分区表读写、固件解析（rawprogram / patch / scatter / OFP / OPS / payload）、
可视化投屏与应用管理。

最新版本与下载：**https://kunawa.cn**（官网正式下载；Gitee 镜像仓库有加速下载）。
更新日志与版本说明见 [`docs/releases/`](docs/releases/)；`CHANGELOG.md` 记录每次用户可见变更。

> 当前为**免费版**（2026-12-04）：账号登录仍然必填（邮箱验证码 / 密码 / 密钥），
> 登录后全部功能开放，不再有订阅、会员等级、卡密、试用期限或功能付费墙。
> 刷写协议栈仍是本地实现，刷机本身不经过服务器；账号 / 云端驱动经服务器校验。

---

## 功能一览（3.0.0）

| 分类 | 功能 |
|---|---|
| 高通 EDL | Qualcomm EDL 刷写、分区表读写、备份还原、Firehose 引导；**GPT 表存在时按 label 自动绑定 XML 包内镜像** |
| Fastboot | 常规刷写、可视刷写、分区擦除 / 格式化 |
| **MTK** | BROM 握手、scatter 解析、DA 直写直读、按 LUN 读设备 GPT（无需 scatter）、读全部 LUN 合并、DA 会话复用、存储类型自动判定（UFS/eMMC 试读反证） |
| 厂商 | 欧加（OPPO/一加）线刷、小米线刷 / FDL |
| 镜像 | payload.bin 提取、OFP / OPS 解包、sparse / super 处理、META 免合并 |
| 工具 | 安卓工具、应用管理、文件传输、投屏、命令行 |
| 账号 | 登录（邮箱 + 验证码 / 密码 / 密钥）、全部功能免费开放、日志上传、Bug 反馈 |

**免费版**：登录账号后所有功能均可使用，无订阅、付费墙、卡密、试用期限或每日次数限制。
登录窗口保留，真实账号校验仍走服务器；旧的订阅数据仅作历史兼容，不再参与权益裁决。
**环境检测**为「设置 › 诊断与日志」里的显式开关，**默认关闭**；开启后才做逆向 / 抓包工具的匿名探测上报。

---

## 下载与安装

- 官网（推荐）：https://kunawa.cn → 下载区，最新安装包 `KunClient-Setup-<version>.exe`
- Gitee 镜像：`https://gitee.com/Xiaokunovoawa/kun-client/raw/mirror/`（完整包，免登录，适合网络受限的环境）

安装包内含 **platform-tools（adb / fastboot）** 与 **scrcpy**，首启即可用，不需要额外下载。
仅限对本人合法拥有、或已获得明确授权的设备使用。

---

## 构建

### C++/Qt6 客户端（主力）

前置：MSYS2 + MinGW-w64 + Qt 6.5+。构建目录除 `build/` 之外均为可随时删除的产物目录（`.gitignore` 已排除）。

```powershell
$env:PATH = 'E:\msys64\mingw64\bin;' + $env:PATH
cd src\cpp

# Release（动态 Qt，跑测试用）
cmake --preset mingw64-release
cmake --build --preset release --target KunClient

# 运行测试
ctest --preset release-tests --output-on-failure
```

```powershell
# 单文件 Release（ucrt64 + 静态 Qt，发行用）
cmake --preset ucrt64-static-release
.\build-static.sh   # 或参考 src/cpp/build-release.sh（含依赖闸门 + 随包许可证拷贝）
```

详细说明见 [`src/cpp/BUILD.md`](src/cpp/BUILD.md)。

### 服务端

```bash
cd _archive/server
npm install
cp config.example.json config.local.json   # 填入你自己的配置（凭据不在仓库中）
node server.js                              # SQLite 落盘 database.sqlite
```

### 官网

```bash
cd _archive/website
npm install
npm run dev        # 或 npm run build && 部署到静态托管
```

---

## 配置

所有真实凭据都**不在仓库里**。`*.local.json`、`.env`、`*.sqlite` 均已在 `.gitignore` 排除。
需要自备的配置项（示例见各目录 `config.example.json` / `.env.example`）：

| 文件 | 需要的字段 |
|---|---|
| `_archive/server/config.local.json` | `jwt_secret`、`admin_email`、`mail.*`（SMTP / OAuth2） |
| `_archive/server/.env` | 数据库路径、端口等 |
| `_archive/website/.env.local` | `NEXT_PUBLIC_API_BASE`、`NEXT_PUBLIC_ADMIN_EMAIL` |

---

## 仓库结构

```
KunClient/
├── src/
│   ├── cpp/                  ★ 主力实现：C++20 / Qt6 桌面客户端
│   │   ├── app/              EDL 工作线程（刷写编排）
│   │   ├── core/             设备标识、EDL 维护、分区保护
│   │   ├── storage/          GPT / payload / OFP / OPS / sparse / super / DynamicSuper 解析
│   │   ├── protocol/         Sahara / Firehose 协议栈
│   │   ├── transport/        串口传输层
│   │   ├── oplus/            欧加（OPPO/一加）固件解包
│   │   ├── kc/               业务层：配置、设备、MTK、工具、安全、日志
│   │   ├── ui/               Qt Widgets 界面（页面 / 对话框 / 控件 / 主题）
│   │   ├── cli/              无头 NDJSON 模式
│   │   ├── tests/            单元测试与 UI 冒烟
│   │   └── CMakeLists.txt
│   └── rust/                 Rust 刷写栈（已冻结，历史保留）
├── _archive/
│   ├── server/               Node.js 服务端（Express + sql.js）
│   ├── website/              Next.js 官网
│   └── qqbot/                QQ 机器人（早期归档）
├── qqbot-dafeiyu/            QQ 机器人（Python + NapCat）
├── third_party/swt-edl/      EDL 引擎**归档参考**（不是构建依赖；主程序用移植后的实现）
├── prototype/                UI 设计原型（不参与构建）
├── docs/                     设计文档（含 docs/releases 发版说明）
├── logo-design_assets/       Logo 设计资产
├── tools/                    构建 / 部署 / 校验脚本
└── tmp/                      本机临时产物（忽略）
```

---

## 第三方许可证

本仓库代码以 **GNU GPL v3.0（GPL-3.0-only）** 协议发布（见 [`LICENSE`](LICENSE) 与
[`LICENSE-GPL-3.0.txt`](LICENSE-GPL-3.0.txt)）。**发行包**随附完整第三方许可证文本
（`THIRD_PARTY-NOTICES*.txt`，Qt LGPL-3.0 / FFmpeg LGPL-2.1+ / platform-tools / scrcpy），
许可证列表与义务见 [`THIRD_PARTY-NOTICES.txt`](THIRD_PARTY-NOTICES.txt) 与 `OPENSOURCE_REPORT.md`。

---

## 开源协议

[GNU GPL v3.0](LICENSE)（SPDX：`GPL-3.0-only`；全文见 [`LICENSE`](LICENSE) / [`LICENSE-GPL-3.0.txt`](LICENSE-GPL-3.0.txt)，
中文授权说明见 [`LICENSE-NOTICE.md`](LICENSE-NOTICE.md)）—— 可自由使用、修改、分发；
分发（无论是否收费）时必须一并提供完整源代码，修改后的作品也须以 GPLv3 发布，且不提供任何担保。

---

## 免责声明

本项目仅用于**学习研究与对本人合法拥有、或已获得明确授权的设备维护**。刷机有风险，
操作不当可能导致设备变砖、数据丢失或保修失效；请勿用于来历不明、遗失或被盗的设备，
也勿用于绕开设备的防盗与账号保护机制。使用本项目即表示你理解并自行承担全部后果。
