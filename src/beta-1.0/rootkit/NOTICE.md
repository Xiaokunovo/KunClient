# rootkit 第三方工具与许可说明

本目录是 KunClient「一键 ROOT」脱机修补镜像用到的第三方工具，均来自各自官方发布渠道，未修改二进制。仅用于调用官方修补流程。

| 文件 | 来源 | 版本 | 许可 |
| --- | --- | --- | --- |
| `magiskboot.exe` | [LeaflightStudio/magiskboot_build](https://github.com/LeaflightStudio/magiskboot_build)（官方 Magisk `magiskboot` 的 Windows 构建，commit `e159716` / 27002） | Magisk 27002（v27.0 同期） | GPL-3.0（Magisk: topjohnwu/Magisk） |
| `magisk/<abi>/*` | [topjohnwu/Magisk v31.1 APK](https://github.com/topjohnwu/Magisk/releases/tag/v31.1) 中 `lib/<abi>/libmagiskinit.so`、`libmagisk.so`、`libinit-ld.so` 原样提取 | v31.1 | GPL-3.0 |
| `magisk-alpha/<abi>/*` | [vvb2060/Magisk Alpha 31100](https://github.com/vvb2060/Magisk/releases/tag/31100) `app-release.apk` 中 `lib/<abi>/libmagiskinit.so`、`libmagisk.so`、`libinit-ld.so` 原样提取 | 31100 | GPL-3.0（Magisk） |
| `ksud.exe` | [tiann/KernelSU v3.3.2](https://github.com/tiann/KernelSU/releases/tag/v3.3.2) `ksud-x86_64-pc-windows-gnu.exe` | v3.3.2 | GPL-2.0（KernelSU） |
| `kernelsu-next/arm64-v8a/*` | [KernelSU-Next/KernelSU-Next v3.4.2](https://github.com/KernelSU-Next/KernelSU-Next/releases/tag/v3.4.2) 官方发布：`ksuinit` 与 8 个内核版本的 `aarch64_{kmi}_kernelsu.ko`（与官方 release 资产逐一核对一致） | v3.4.2 | GPL-2.0（KernelSU Next） |
| `sukisu/arm64-v8a/*` | [SukiSU Nova v3.0.1](https://git.nya.shirkneko.top:20003/shirkneko/SukiSU/releases/tag/v3.0.1) 官方发布（自建 Forgejo）：`ksuinit-aarch64` 与 9 个内核版本的 `lkm-aarch64-{kmi}_kernelsu.ko`（android17-6.18 按 KMI 代际分 `kg5` / `kg6`，与官方 release 资产逐一核对一致） | Nova v3.0.1 | GPL-2.0（SukiSU） |
| `kptools.exe`、`msys-2.0.dll`、`msys-z.dll` | [bmax121/KernelPatch 0.14.0](https://github.com/bmax121/KernelPatch/releases/tag/0.14.0) `kptools-msys2-win.7z` | 0.14.0 (`e00`) | GPL-2.0（KernelPatch） |
| `kpimg` | [bmax121/APatch 11307](https://github.com/bmax121/APatch/releases/tag/11307) APK 内 `assets/kpimg` | APatch 11307 | GPL-2.0（KernelPatch / APatch） |
| `folkpatch/kpimg` | [LyraVoid/KernelPatch 0.14.0](https://github.com/LyraVoid/KernelPatch/releases/tag/0.14.0) `kpimg-android`（与 [LyraVoid/FolkPatch 115478](https://github.com/LyraVoid/FolkPatch/releases/tag/115478) APK 内 `assets/kpimg` 逐字节一致，SHA-256 `b3d6fc1d…a5d1`） | 0.14.0 (`e00`) | GPL-2.0（KernelPatch / FolkPatch） |

面具安装包（Magisk v31.1 / Magisk Alpha 31100 / KernelSU v3.3.2 / KernelSU Next v3.4.2 / SukiSU Nova v3.0.1 / APatch 11307 / FolkPatch 115478 官方 APK）不打进 exe，由客户端首次使用时从站点 `assets/root/` 下载并校验 SHA-256 后缓存到本地。

APatch 与 FolkPatch 都需要超级密钥（由用户在小窗「密钥」里自己设置：8~63 位字母+数字；留空自动生成），修补时用 `kptools -S` 写入镜像。

**许可全文**：`LICENSES/GPL-3.0.txt`（适用 Magisk、Magisk Alpha、MagiskBootBuild）与 `LICENSES/GPL-2.0.txt`（适用 KernelSU、KernelSU Next、SukiSU、KernelPatch、APatch、FolkPatch）。

**源码获取（GPL 义务）**：以上各组件的对应版本源代码可在上表所列官方仓库的对应 release / tag 获取。
依据 GPL-2.0 与 GPL-3.0，如您需要本程序随包二进制对应的源代码副本，
请通过项目仓库 issue 联系我们，我们将在三年内免费提供对应版本的源码。

> Magisk、Magisk Alpha、KernelSU、KernelSU Next、SukiSU、KernelPatch、APatch、FolkPatch、MagiskBootBuild 均为独立开源项目，与 KunClient 无隶属关系；此处仅按各自许可证随程序调用其官方工具。