# KunClient 2.1.0 — 发版说明

> 版本号 **2.1.0**（2.0.8 基础上新增 Y700 一键免解 Root 与 Y700 固件下载）
> 发布日期：2026-11-01

---

## 一、发版产物（两个版本，任选其一）

| 项 | 普通版（未 UPX） | UPX 版 |
|---|---|---|
| 分发包 | `KunClient-2.1.0-win64.7z` | `KunClient-2.1.0-win64-upx.7z` |
| 包大小 | 65,482,708 B（62.4 MiB） | 66,496,145 B（63.4 MiB） |
| 包 MD5 | `73c3dfbc4e2c234865ee944e4d8b4bc7` | `697a325d534845e01d8dde086f08b577` |
| 包 SHA-256 | `cea706be6be10c88c8546d4b061364e8d1ccaea24e9bfa7d8e01f1216a715a93` | `0caf4ed690a2d57db0b414df235e715f29918cf9bc4cdcba07fe4415aa9248fd` |
| 解压后 | 108 文件 / 152.3 MiB | 108 文件 / 92.6 MiB |
| 主程序大小 | 6,346,240 B（6.1 MB） | 1,952,768 B（1.9 MB，UPX --best --lzma） |
| 主程序 MD5 | `6d320c4e67c86eaaeadb35c0302aba33` | `81ab986c459337592dee70914a24915b` |
| 主程序 SHA-256 | `6a3c34661fc723477148e46eb9ceb1394475d0b0de7c4467d43d2b3138a8b291` | `38ec181f7132953ccbb3abdfd2fd895b0c42dfdeeb21c6275c6a3b759b509f2c` |
| 适用场景 | 不想碰 UPX（部分杀软会误报 UPX 体）；解压后占盘多 60 MiB | 解压后体积小 60 MiB；主程序小 3 倍 |

- **`src/cpp/dist/` 当前是 UPX 构建产物**（`--no-upx` 的那份已被 `dist/` 覆盖，
  但打包好的 `KunClient-2.1.0-win64.7z` 里仍是未 UPX 版本，二者互不影响）。
- 构建方式：CMake Release（动态 Qt6）→ `ldd` 依赖闭包 + 依赖闭包闸门 → strip →
  UPX 5.2.1（只压主程序与 dist 顶层 DLL，**插件目录不压**）→ 脱环境烟测。
- 随包资源：`dist/y700root/`，67 个文件 / 61.7 MiB（Root 引导/efisp/ABL/ko/管理器
  APK/platform-tools/NDM/7-Zip/固件目录），两个版本的资源完全一致。
- 脱环境实测：两版都通过（剥离 mingw64 的 PATH 后：主窗口出图、「一键 Root」页出图；
  UPX 版另跑「固件下载」页截图确认资源加载正常）。
- 服务端上传：**未上传**（本项目服务器已关停；这是本地分发包）。

> 本机构建时 `mingw64/bin/upx.exe` 被杀软清掉，构建脚本已改为自动回退
> `ucrt64/bin/upx.exe`（UPX 5.2.1），以后跑 `./build-release.sh` 默认就会做 UPX；
> 需要不压缩版时用 `./build-release.sh --no-upx`。

## 二、本版新增

### 1. Y700 一键免解 Root（侧栏「一键 Root」）

移植 Y700Remote cold v3.2.3（反编译 + 字符串解密后整套重写为 C++）：

- 四代 TB322FC：现场动态 Root（读 boot/init_boot/vbmeta/abl → 内核或 ramdisk 修补 →
  AVB 重签 → 按槽写回），支持 KernelSU / SukiSU / APatch 与「恢复原版」；
- 五代 TB323FU：efisp + 所选槽 init_boot（KernelSU / SukiSU）；
- 无极 TB324ZC：ABL + efisp + 所选槽 init_boot（KernelSU / SukiSU）；
- 槽位 A / B / 双槽；每个分区写后整分区回读 SHA256；资源 67 项按 manifest 校验；
- 自动进 9008（随包 ADB 重启 + 端口枚举）、Root 完成后自动等系统启动并安装管理器；
- 「安装管理器」按钮支持设备已开机时单独补装（不进 9008、不写分区）。

### 2. Y700 固件下载（侧栏「固件下载」）

移植 Y700Remote「下载与解压」页：

- 官方包（四代 7 / 五代 5 / 无极 1）与移植包（四代 3）共 16 个，内置 **NDM 1.4.10**
  下载（本机接口提交链接 + NDM 任务库轮询进度，完成后原地使用）；
- 内置便携版 **7-Zip** 解压（`7z l -slt` 预检磁盘/路径 → `7z x -bsp1` 进度 →
  逐文件核对）；「安装 7-Zip」可把 26.03 装到系统。

> 完整变更见 [CHANGELOG-2.1.0.txt](CHANGELOG-2.1.0.txt) 与 [CHANGELOG.md](CHANGELOG.md)；
> 技术移植说明见 [docs/root/PORT-README.md](docs/root/PORT-README.md)。

---

## 三、安装与使用

1. 用 7-Zip 解压 `KunClient-2.1.0-win64.7z` 到任意目录（**不要只拷 exe**：
   `dist/` 里的 DLL、插件和 `y700root/` 资源必须与 exe 同目录）。
2. 双击 `KunClient.exe` 运行（Windows 10/11 x64）。
3. 侧栏「一键 Root」做 Y700 免解 Root；「固件下载」下载/解压官方包。
4. 资源完整性：页面里「校验资源」会按 `y700root/manifest.json` 校验 65 项
   （67 个文件含 README/manifest）的大小与 SHA256，缺一项会明确报错并停止。

---

## 四、验证记录

- 构建：`src/cpp/build-release.sh --no-upx` 全流程通过（CMake Release → 依赖闭包
  闸门 `[OK] 依赖闭包完整` → strip → 脱环境两项烟测通过）。
- 单元测试：`ctest` **37/37 通过**（含新增 NDM 协议 144 断言、7-Zip 真实往返解压）。
- 包内实测：直接运行 `dist/KunClient.exe --page Y700Download` 截图成功，
  资源目录解析为 `dist/y700root/download`，16 个固件包/4 个分类加载正常。
- **未做**：真实 Y700 实机 Root 回归、真实 NDM 下载 10 GiB 固件的端到端联调。

---

## 五、风险提示

- Root 会改动设备引导分区（boot/init_boot/vbmeta/abl/efisp）。请保持电量、
  全程不要断开 USB、先自行备份并准备恢复手段；本版本未在实机回归。
- 固件下载链接是 Y700Remote 作者提供的固定外链（联想 CDN / alist 分享盘），
  可用性由对方维护；下载完整性由文件大小与 7-Zip 校验共同保证。
- 资源目录含第三方固件片段与管理器 APK，仅限机主本人设备维护使用，不得商用分发
  （详见 `dist/y700root/README.md`）。
