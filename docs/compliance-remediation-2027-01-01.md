# 合规整改记录（2027-01-01）

依据：`docs/legality-review-2027-01-01.md`（KunClient 项目合法性审查报告）

## 已完成的整改

| 审查项 | 整改内容 | 涉及文件 |
|---|---|---|
| P0-1 源码未公开 | 把 `src/beta-1.0`（1.0.x Rust 客户端源码）纳入 git 并随本次提交推送到 GitHub / Gitee，打 `v1.0.18` tag | `src/beta-1.0/**` |
| P0-2 许可声明打架 | 根 README「开源协议」、`THIRD_PARTY-NOTICES.txt` 第 1 条、`third_party/swt-edl/README.md` 统一改为 **GPL-3.0-only**；补上 `LICENSE-GPL-3.0.txt`（`LICENSE` 里引用的全文文件名） | `README.md`、`THIRD_PARTY-NOTICES.txt`、`third_party/swt-edl/README.md`、`LICENSE-GPL-3.0.txt`（新增） |
| P0-3 发行包缺许可文本 | `pack-single.py` 把 `LICENSE`、`LICENSE-GPL-3.0.txt`、`THIRD_PARTY-NOTICES*`、`DISCLAIMER.md` 打进单文件 exe 的资源包 `legal/` 目录；`tools.zip` 找回 Google 官方 `NOTICE.txt`；`rootkit/` 增加 `LICENSES/GPL-2.0.txt`、`GPL-3.0.txt`，`NOTICE.md` 补「许可全文 + 源码获取」承诺 | `src/beta-1.0/pack-single.py`、`src/beta-1.0/rootkit/NOTICE.md`、`src/beta-1.0/rootkit/LICENSES/*` |
| P0-4 用户协议与 GPL 冲突 | 删除「个人的、非独占的、不可转让的、可撤销的使用许可」「严禁反向工程、二次打包、用于搭建同类商业服务」等与 GPLv3 冲突的条款，改为尊重 GPL 权利的表述；相应调整「知识产权」一节措辞 | `src/beta-1.0/crates/kun-website/src/templates/legal_terms.html`、`src/rust2/.../legal_terms.html` |
| P0-5 「离线可用」与强制登录矛盾 | 隐私政策改为「全部功能需注册并登录账号后使用（免费）；刷机/分区等操作在本机完成，设备数据不上传」 | `legal_privacy.html`（beta-1.0 与 rust2 两处） |
| P1 小米 EDL 签名 | **已彻底移除内置免授权签名**（2027-01-01 第二轮）：删除 `xiaomi_sig.rs` 里的 `BUILTIN_SIGNATURES` 5 条签名数据、`decode_builtin`、`chip_may_use_builtin` 与 `FirehoseClient::authenticate_xiaomi_builtin`；`edl_session` 在设备要求认证时不再自动尝试任何内置签名，仅使用用户提供的自定义签名，未提供则直接报错并提示去设置粘贴签名；授权弹窗删除「小米 · 内置签名」模式，只保留「小米 · 自定义签名 / OPPO VIP」；`src/rust2` 旧快照同步移除；第三方声明与构建注释同步更新 | `src/beta-1.0/crates/kun-edl/src/{xiaomi_sig.rs,firehose.rs,chip.rs}`、`kun-edl/tests/protocol.rs`、`kun-app/src/edl_session.rs`、`kun-cli/src/main.rs`、`kun-ui/src/main.rs`、`kun-ui/ui/{AuthDialog,SettingsDialog}.slint`、`kun-ui/tests/vip_dialog_contract.rs`、`THIRD_PARTY-NOTICES-COPIED-CODE.md`、`build-release.sh`；`src/rust2` 对应文件 |
| P1 C++ MtkDaPatch | 删除 DA2 补丁真实实现（短路 sgpt/SLA 校验、DA.SLA DISABLE、Carbonara 识别等），改为合规占位空壳（不做任何字节修改）；单测改为验证占位语义；CMake 注释同步 | `src/cpp/kc/mtk/MtkDaPatch.h/.cpp`、`src/cpp/tests/MtkProtocolTest.cpp`、`src/cpp/CMakeLists.txt` |
| P1 环境检测口径 | 隐私政策第三、七条按版本说明：1.0.x 仅上报 操作系统/架构/版本号；C++/Qt6 版才检测进程名/CA/代理 | `legal_privacy.html`（两处） |
| P2 Qt 静态链接表述 | `THIRD_PARTY-NOTICES.txt` 改为说明「动态链接或静态链接（整体 GPLv3 下依 LGPLv3 §4(b) 合规）」 | `THIRD_PARTY-NOTICES.txt` |
| P2 opensource 误提交 | `.gitignore` 忽略 `/opensource/`、`/deliverables/`、`/backups/`、`/videos/`、`/.screenshots/`、`/docs/promo/` | `.gitignore` |
| P2 QQ 机器人 | `qqbot-dafeiyu/README.md` 顶部加合规提示（内部工具、NapCat 风险、群消息会发 DeepSeek API 需告知群成员） | `qqbot-dafeiyu/README.md` |

## 未完成 / 需人工确认（本轮无法代办）

1. **重新打包发布**：以上源码改动（`pack-single.py`、`AuthDialog.slint`、移除内置签名后的 `kun-edl/kun-app/kun-cli/kun-ui`）需要在下一次 `build-single-beta.ps1` 重新构建后才会进入 exe；已发布的 1.0.18 二进制仍是旧资源包且仍包含内置签名。建议版本号 +1 后重打并把 `v1.0.19` 源码 tag 与二进制对齐。
2. **法务确认**：`MtkDaPatch` 移除后的 C++ 版本发布计划，建议让执业律师复核。
3. **ICP / 域名实名**：官网无 ICP 备案号（服务器在中国香港，通常无需大陆 ICP 备案），请自行确认 `.cn` 域名实名与香港主机合规。
4. **代码签名**：2027-01-01 已对 `deliverables/1.0.18/KunClient-1.0.18.exe` 完成 Authenticode 签名（RSA-3072 / SHA-256，带 DigiCert RFC3161 时间戳）。使用的是本机生成的自签名证书（主题 `CN=KunClient, O=KunClient, C=CN`，SHA-1 指纹 `2699223E829B875D3533A59BE15AE5CFBE50946C`，有效期至 2030-01-01，私钥不可导出、仅存于本机当前用户证书存储）；公钥证书导出在 `deliverables/1.0.18/KunClient-CodeSigning.cer`，未签名原件备份在 `backups/KunClient-1.0.18.unsigned.exe`。签名后 exe 的 SHA-256 变为 `ab7dea8e…43ebc2cc`，已用 `.keys/update-private.pem` 重新生成三份更新签名清单（`update-manifest.json`、`update-manifest-beta.json`、`KunClient-1.0.18.exe.sig.json`）并更新 `KunClient-1.0.18-SHA256.txt`。⚠️ 自签名证书不受公共信任，其他电脑上仍会显示"未知发布者"/SmartScreen 警告；如需真正可信的发布者签名，需购买受信任 CA 的代码签名证书（OV/EV，需企业资质）后用其 `.pfx` 重签。
5. **`third_party/swt-edl` 来源**：原始上游出处无法查证，README 已加来源说明；如您是权利人可联系更正。
6. **凭据**：`docs/releases/*-DEPLOY.md` 等文档仍含服务器地址/SSH 端口（历史已公开信息），如需彻底脱敏请另行处理。

## 提交与远端同步结果

- 主整改提交 `cd39b04`：1294 个文件（含 `src/beta-1.0` 全量源码、rootkit 许可文件），已推送 GitHub `origin/main` 与 Gitee `gitee/main`。
- 许可文件标准化提交 `e2fbd52`：`LICENSE` 改为 GPLv3 全文，中文授权说明移到 `LICENSE-NOTICE.md`，`pack-single.py` 同步打包 `LICENSE-NOTICE.md`，已推送两个远端。
- `LICENSE` / `LICENSE-GPL-3.0.txt` 最终替换为 SPDX 官方 GPLv3 标准文本（提交 `abb866b`）；GitHub API 已识别仓库许可为 `GPL-3.0`（GNU General Public License v3.0）。
- 源码 tag `v1.0.18` 指向 `abb866b`，已推送到 GitHub 与 Gitee。
- 说明：工作区另有一组 `src/beta-1.0/crates/kun-ui/**` 的未提交改动（移除 AndroidToolsPage 等），不是本次整改产生的，未纳入以上提交，原样保留在工作区。

