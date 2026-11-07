# KunClient 2.1.1 — 发版说明

> 版本号 **2.1.1**（2.1.0 基础上：机型列表补齐 Y700 一代/二代/三代）
> 发布日期：2026-11-01

---

## 一、发版产物（两个版本，任选其一）

| 项 | 普通版（未 UPX） | UPX 版 |
|---|---|---|
| 分发包 | `KunClient-2.1.1-win64.7z` | `KunClient-2.1.1-win64-upx.7z` |
| 包大小 | 65,477,412 B（62.4 MiB） | 66,498,778 B（63.4 MiB） |
| 包 MD5 | `69fe283b26a4a2769b6b35a44d261d34` | `0b42d5016078044c0f146e642348a0c8` |
| 包 SHA-256 | `3bde4591019f8050df59978ba7930808cc20fc23b2ad16483d67f340014f4c1f` | `8b3f70a26eda32976379144031cdadec85e7ead451d1de71401af707412f14ae` |
| 解压后 | 108 文件 / 152.9 MiB | 108 文件 / 92.6 MiB |
| 主程序 | 6,351,872 B（6.1 MB） | 1,954,304 B（1.9 MB） |
| 主程序 MD5 | `e9abc492cf579363333431499656e661` | `827a83b0e3053eee194e8082ad657167` |
| 主程序 SHA-256 | `7d0449a5c97458b297d381268581888a64440c220d2adcfc7956fab9edf33f6a` | `ce96d245dcb3ec236e2c996bee6921f55c2b1e83e1c7529caca58d99ce26b7ca` |

- `src/cpp/dist/` 当前是**普通版**（最后一次 `--no-upx` 构建）产物。
- 随包资源：`dist/y700root/`，67 个文件 / 61.7 MiB，两个版本一致。
- 构建：CMake Release（动态 Qt6）→ `ldd` 依赖闭包 + 闸门 → strip → [UPX 5.2.1] →
  脱环境烟测（主窗口 + 一键 Root 页；UPX 版额外验证固件下载页）。
- 服务端上传：未上传（项目服务器已关停，这是本地分发包）。

---

## 二、本版变更：机型列表补齐 一代/二代/三代

- Root 页机型下拉从 3 项补到 **6 项**（与原工具一致）：
  Y700 一代 / 二代 / 三代 / 四代 / 五代 / 无极，**默认仍选四代**。
- 一代/二代/三代在源工具里**只做机型识别、没有 Root 实现与资源**，因此选中后：
  - 「一键免解 Root」「安装管理器」**禁用**；
  - 提示文案沿用原工具 `Bd.ResourceStatus` 原文：
    「缺少本机型已核验的引导、免解 ABL 和内核适配资源，暂不能执行免解 Root。」
  - RootWorker 侧同样按该文案拒绝（防止绕过 UI 直接调用）。

### 实机 UI 验证记录（UIA 自动化，非人工目测）

用 Windows UI Automation 启动 `dist\KunClient.exe --page Y700Root`、真实鼠标点击机型下拉：

```
COMBO_COUNT=4（端口/机型/管理器/槽位）
POPUP_ITEMS=Y700 一代 | Y700 二代 | Y700 三代 · TB321 | Y700 四代 · TB322FC | Y700 五代 · TB323FU | Y700 无极 · TB324ZC
点击「Y700 一代」→ COMBO_VALUE=Y700 一代
[一代] 一键免解 Root enabled=False
[一代] 安装管理器 enabled=False
[一代] HINT=Y700 一代：缺少本机型已核验的引导、免解 ABL 和内核适配资源，暂不能执行免解 Root。
```

（截图：`tmp/y700root-gen1.png`）

### 为什么不做这三代的 Root

Y700Remote v3.2.3 的机型表 `BE.models` 里 `y700_1/2/3` 没有 `available` 标记；
Root 入口 `BE.A(facts, modelId)` 对 `!Available` 直接抛错；`root_profiles.json` 里
相关条目全部 `placeholder=true, files=[]`（含恢复原版）。**源工具本身没有这三代的
Root 实现与资源**，不存在可移植内容（不是本移植漏做）。若要真做，属于新研发，
需要这三代的实机 + 对应引导/内核模块/ABL 样本。

---

## 三、其余功能（与 2.1.0 相同）

- Y700 一键免解 Root：四代现场动态 Root（AVB 重签）、五代 efisp+init_boot、
  无极 ABL+efisp+init_boot；槽位 A/B/双槽；写后整分区回读 SHA256；
  自动进 9008、自动安装管理器、四代一键恢复原版。
- Y700 固件下载：官方包/移植包 16 个，内置 NDM 1.4.10 下载 + 7-Zip 解压。
- 详见 [CHANGELOG-2.1.1.txt](CHANGELOG-2.1.1.txt)、[CHANGELOG.md](CHANGELOG.md)、
  [docs/root/PORT-README.md](docs/root/PORT-README.md)。

---

## 四、验证记录

- 构建：`build-release.sh`（2.1.1）全流程通过，两种产物脱环境烟测均通过。
- 版本号：`CMakeLists.txt` / `kc/version.h` / UA 均为 `2.1.1`。
- UI：机型下拉 6 项、一代选中后按钮禁用 + 原工具提示（UIA 自动化验证，见上）。
- 测试：`ctest` 37/37 通过（沿用 2.1.0 的测试套件；本版仅机型枚举与 UI 启用态变化）。
- 未做：真实 Y700 实机 Root 回归、真实 NDM 大文件下载端到端联调。

---

## 五、风险提示

- Root 会改动设备引导分区；请保持电量、勿断 USB、先自备恢复手段。
- 一代/二代/三代目前**不支持** Root（原工具亦不支持），页面会明确提示。
- UPX 压缩体在部分杀软启发式里可能被误报；介意请用普通版。
- 资源目录含第三方固件片段/管理器 APK/NDM/7-Zip，仅限机主本人设备维护使用，
  不得商用分发（详见 `dist/y700root/README.md`）。
