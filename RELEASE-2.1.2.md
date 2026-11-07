# KunClient 2.1.2 — 发版说明

> 版本号 **2.1.2**（2.1.1 基础上：「关于」页鸣谢名单新增 木尘）
> 发布日期：2026-11-01

---

## 一、发版产物（两个版本，任选其一）

| 项 | 普通版（未 UPX） | UPX 版 |
|---|---|---|
| 分发包 | `KunClient-2.1.2-win64.7z` | `KunClient-2.1.2-win64-upx.7z` |
| 包大小 | 65,481,796 B（62.4 MiB） | 66,496,372 B（63.4 MiB） |
| 包 MD5 | `0349fd0121e95ecb9628eaffdea0825e` | `555309a462dcc1b66a5815de65f403af` |
| 包 SHA-256 | `dd5ec4cddced68690e0a157bb7801df2a44ccd4d5954cfcbf6f152f4406e261b` | `f68f32ce44d30932e51d17fc4682a1b29b9d75fce9c35a99b14e13cf69b152b9` |
| 解压后 | 108 文件 / 152.9 MiB | 108 文件 / 92.6 MiB |
| 主程序 | 6,351,872 B（6.1 MB） | 1,954,816 B（1.9 MB） |
| 主程序 MD5 | `bdbdb581ae86345601459d29d0010927` | `d0c286e70140a8fad18b0ef55d776faa` |
| 主程序 SHA-256 | `58f84635cd5a684d726e989266e3f345bcbc6fb7d01ecc6c1f2ee0b6f97b101a` | `76941fb4772de01863f6313b335a26ac0946278ead746c75c40b9b13b22dd406` |

- `src/cpp/dist/` 当前是**普通版**（最后一次 `--no-upx` 构建）产物。
- 随包资源：`dist/y700root/`，67 个文件 / 61.7 MiB，两个版本一致。
- 构建：CMake Release → `ldd` 依赖闭包 + 闸门 → strip → [UPX 5.2.1] → 脱环境烟测
  （主窗口 + 一键 Root 页）。
- 服务端上传：未上传（项目服务器已关停，本地分发包）。

---

## 二、本版变更

- 「关于」页 **鸣谢** 列表新增：**木尘（QQ: 1742192857）**。
  （同时同步了归档官网 `_archive/website/src/components/Showcase.tsx` 的鸣谢数组，
  保持 App 与官网口径一致。）
- 版本号 2.1.1 → **2.1.2**（`CMakeLists.txt` / `kc/version.h` / UA）。
- 其它功能与 2.1.1 完全一致，无改动。

### 验证记录

- 「关于」页截图确认：版本显示 **2.1.2**，鸣谢列表按顺序
  「香菜 → 魚 → 张天师 → Ramdisk → 小楠xiaonan → 清辞 → 皓皓的小月 → **木尘** → GitHub」。
- 两种产物均通过脱环境烟测（剥离 mingw64 的 PATH 后启动并出图）。
- ctest 沿用 2.1.1 的 37/37（本版仅名单/版本号变化，未改逻辑）。

---

## 三、其它功能（与 2.1.1 相同）

- Y700 一键免解 Root：四代 TB322FC 现场动态 Root（AVB 重签）、五代 TB323FU
  （efisp + init_boot）、无极 TB324ZC（ABL + efisp + init_boot）；槽位 A/B/双槽；
  写后整分区回读 SHA256；自动进 9008、自动安装管理器；四代一键恢复原版。
- 机型下拉 6 项（一代/二代/三代列出但禁用 Root，提示原工具资源状态文案）。
- Y700 固件下载：官方包/移植包 16 个，内置 NDM 1.4.10 + 7-Zip 解压。
- 详见 [CHANGELOG-2.1.2.txt](CHANGELOG-2.1.2.txt)、[CHANGELOG.md](CHANGELOG.md)、
  [docs/root/PORT-README.md](docs/root/PORT-README.md)。

---

## 四、风险提示

- Root 会改动设备引导分区；请保持电量、勿断 USB、先自备恢复手段。
- 一代/二代/三代目前**不支持** Root（原工具亦不支持），页面会明确提示。
- UPX 压缩体在部分杀软启发式里可能被误报；介意请用普通版。
