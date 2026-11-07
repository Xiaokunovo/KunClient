# Y700 Root 资源（移植自 Y700Remote）

本目录是 **Y700 一键免解 Root** 功能随包分发的二进制资源，全部复制自本机安装的
Y700Remote（cold v3.2.3，安装目录 `C:\Program Files\Y700Remote`），来源与用途如下。

| 子目录/文件 | 来源（原工具内相对路径） | 用途 |
|---|---|---|
| `dynamic-root/` | `bin\dynamic-root\` | 四代 TB322FC 现场动态 Root：`kptools.exe`+`kpimg`（APatch 内核补丁）、`ksuinit`/`sukiinit`（LKM init 包装）、`ksu.ko`/`suki.ko`、`ksu.apk`/`suki.apk`/`apatch.apk`（管理器）、`test-abl.bin`（信任 AOSP 测试密钥的 ABL）、`aosp-test-avb.xml`（RSA-4096 测试私钥，用于 vbmeta 重签）、`msys-2.0.dll`/`msys-z.dll`（kptools 运行时） |
| `gen5-root/` | `bin\gen5-root\` | 五代 TB323FU：`efisp.efi`、`ksu/suki-android16-6.12.ko`、`2.0.02.083/`、`2.0.11.043/` 两套签名固件多镜像引导（8 个镜像 + `qsahara_device_programmer.xml`） |
| `wuji-root/` | `bin\wuji-root\` | 无极 TB324ZC：`abl.img`、`efisp.efi`、`ksu/suki-android16-6.12.ko`、通用八镜像引导（`multi_image*.mbn`、`prog_firehose_ddr.elf`、`xbl*.elf` 等） |
| `loader.melf` | `loader.melf`（安装目录根） | 四代 TB322FC 的 Sahara 引导（image id 13） |
| `download/` | `bin\ndm\NeatDM.exe`、`bin\7zip\{7z.exe,7z.dll}`、`tools\7z2603-x64.exe`、根目录 `download_catalog.json` / `7zip_config.json` | Y700 固件下载：内置 NDM 1.4.10 下载官方包/移植包（本机接口 127.0.0.1:10007 + NDM 任务库）、内置 7-Zip 解压（随包 7z.exe；另附 26.03 安装包供安装到系统） |
| `platform-tools/` | `bin\adb.exe`、`bin\fastboot.exe`、`bin\AdbWinApi.dll`、`bin\AdbWinUsbApi.dll` | Root 完成后用 ADB 等系统启动 / 安装管理器；未选 9008 端口时用 ADB 自动重启进入 EDL |
| `licenses/` | `licenses\` | KernelSU GPL-2.0 等第三方许可文本 |
| `manifest.json` | 由本目录实际文件生成 | 每个文件的 size + SHA256；程序启动/执行前逐文件校验，损坏即停止 |

## 校验

`manifest.json` 中 `dynamic-root/gen5-root/wuji-root` 内各文件的 size/SHA256
与 Y700Remote 自带的 `dynamic_root_tools.json`、`gen5_resources.json`、
`wuji_resources.json` 逐一核对一致（只少了 `tools/fh_loader.exe`、
`tools/QSaharaServer.exe` —— 本项目用原生 Sahara/Firehose 协议栈，不再随包外部工具）。
其它文件（ksuinit/sukiinit/kptools/kpimg/test-abl.bin/loader.melf/APK 等）
的哈希由复制时实测生成。

## 许可与风险

- KernelSU / SukiSU 内核模块与管理器 APK 遵循其各自开源许可（见 `licenses/`）。
- `efisp.efi`、`abl.img`、`loader.melf`、签名固件引导镜像为联想/高通/第三方机主提供的
  固件片段，仅用于机主本人的设备维护；不得用于商业分发。
- `aosp-test-avb.xml` 是 AOSP 公开测试密钥（非任何厂商真实密钥），仅用于本工具
  「免解 BL」路线的 vbmeta 重签。
- 这些资源会直接写进设备引导分区，**任何校验失败都应中止，不要跳过**。
