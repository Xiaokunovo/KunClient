cmake_minimum_required(VERSION 3.24)

# ─────────────────────────────────────────────────────────────────────────────
#  KunClient — C++/Qt6 刷机工具
#  以 SWT-EDL 的 EDL 引擎为基底，扩展为完整的 KunClient 客户端。
#  工具链：MSYS2 MinGW64 GCC 16.x + Qt6 (系统级安装于 mingw64/)
# ─────────────────────────────────────────────────────────────────────────────

project(KunClient VERSION 4.1.0 LANGUAGES CXX)

# ── KC_FORCE_STATIC_DEPS：单文件构建开关 ─────────────────────────────────────
#  让 find_library 优先选静态 .a（否则 MinGW 默认先命中 .dll.a 导入库，
#  导致 libpng/freetype/harfbuzz/openssl 等仍走 DLL）。静态 Qt preset 会打开。
option(KC_FORCE_STATIC_DEPS "Link all third-party deps statically" OFF)
# 体积优化：静态单文件产物用。-Os + -ffunction-sections/-fdata-sections + --gc-sections
# 只影响我们自己的目标文件（Qt 静态库是预编译的，不受影响），收益有限但无害。
option(KC_SIZE_OPT "Compile for size and garbage-collect unused sections" OFF)
# 静态构建下丢弃 OpenSSL（走 Schannel）；见下方详细注释。
option(KC_DROP_OPENSSL "Do not link OpenSSL (static build + Schannel TLS backend)" OFF)
if(KC_FORCE_STATIC_DEPS)
    set(CMAKE_FIND_LIBRARY_SUFFIXES ".a;.lib")
    # 静态 Qt 的传递依赖组固定在链接行末尾，直接前置依赖库追不上顺序。
    # 把全部归档包进 --start-group/--end-group 让 ld 反复重扫直到解析完。
    # 注意：Ninja 把对象+库合并进 rsp 并展开在 <OBJECTS> 位置，所以 group
    # 必须包住 <OBJECTS>（rsp）而不是 <LINK_LIBRARIES>（此时为空）。
    set(CMAKE_CXX_LINK_EXECUTABLE
        "<CMAKE_CXX_COMPILER> <FLAGS> <CMAKE_CXX_LINK_FLAGS> <LINK_FLAGS> -Wl,--start-group <OBJECTS> -o <TARGET> <LINK_LIBRARIES> -Wl,--end-group")
endif()

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)
set(CMAKE_AUTOMOC ON)
set(CMAKE_AUTORCC ON)

# ── Payload 解包用的压缩库 ───────────────────────────────────────────────────
#  REPLACE_BZ / REPLACE_XZ / REPLACE_ZSTD 三种操作分别对应 libbz2 / liblzma / libzstd。
#  静态单文件构建下 KC_FORCE_STATIC_DEPS 会把 find_library 切到 .a，这里只要给名字。
set(KC_COMPRESSION_LIBS bz2 lzma zstd)

# ── Qt6 模块 ─────────────────────────────────────────────────────────────────
#  Core/Widgets/SerialPort/Xml — SWT-EDL 原有
#  Network                     — KunClient HTTP 通信（登录/下载/更新/环境上报）
find_package(Qt6 6.5 REQUIRED COMPONENTS Core Widgets SerialPort Xml Network)
# Test 组件**只在跑单测时需要**，而且不能放进上面那行 REQUIRED：
# 发布用的精简 Qt（E:/qt6-min/6.12.0）里根本没有 Qt6Test，一旦 REQUIRED，
# 单文件发布构建的 configure 阶段就直接失败（实测：Could NOT find Qt6Test）。
# 这里单独按「可选」找，用到的地方再用 TARGET Qt6::Test 守卫。
find_package(Qt6 6.5 QUIET COMPONENTS Test)

qt_standard_project_setup()

# ── MTK LibUsb 直连传输（2026-11-04，可选依赖）────────────────────────────────
#  用途：给 MTK 的 BROM/DA 加一条 libusb bulk 通道，跳过 usbser 转发的 COM 口。
#  见 kc/mtk/MtkUsbTransport.h 的完整说明（需要什么驱动、怎么判断走哪条通道）。
#
#  🔴 这是**可选**依赖，而且是"没有也必须能编"的那种：
#     · 装了 libusb（本机 ucrt64）→ KC_MTK_USB=1，编进真实实现；
#     · 没装（本机 mingw64 / 别人的机器）→ 只打一条 WARNING，KC_MTK_USB=0，
#       MtkUsbTransport 编成一个恒失败的空壳，MtkDeviceSession 静默回退串口。
#     目标只有一个：**配置阶段不许因为缺 libusb 而失败**。
option(KC_MTK_USB "Enable the optional LibUsb bulk transport for MTK (skips usbser)" ON)

set(KC_MTK_USB_AVAILABLE OFF)
if(KC_MTK_USB AND WIN32)
    # 只认**编译器自己前缀**下的 libusb：MinGW 的静态库不能跨工具链混用
    # （mingw64 的 gcc 链 ucrt64 的 .a 会报符号/运行时对不上）。本机两套并存，
    # 不做这个约束就会"配置成功、链接炸掉"或更糟："链接成功、运行时崩"。
    get_filename_component(KC_TOOLCHAIN_PREFIX "${CMAKE_CXX_COMPILER}" DIRECTORY)
    get_filename_component(KC_TOOLCHAIN_PREFIX "${KC_TOOLCHAIN_PREFIX}" DIRECTORY)
    # ucrt64 的 libusb 头文件在 <prefix>/include/libusb-1.0/libusb.h
    find_path(KC_LIBUSB_INCLUDE_DIR
        NAMES libusb.h
        HINTS "${KC_TOOLCHAIN_PREFIX}/include/libusb-1.0"
        NO_DEFAULT_PATH)
    # 优先静态 .a（单文件 exe 承诺）；退而求其次才接受导入库。
    find_library(KC_LIBUSB_LIBRARY
        NAMES libusb-1.0.a usb-1.0 libusb-1.0
        HINTS "${KC_TOOLCHAIN_PREFIX}/lib"
        NO_DEFAULT_PATH)
    if(KC_LIBUSB_INCLUDE_DIR AND KC_LIBUSB_LIBRARY)
        set(KC_MTK_USB_AVAILABLE ON)
        # 🔴 单文件 exe 承诺：如果只找到 .dll.a / .lib 导入库，链接出来的 exe 会
        #    在**运行时**要求 libusb-1.0.dll —— 那就不再是单文件了。静态包发出去
        #    到用户机器上会变成"点开没反应"（缺 DLL）。所以这种情况必须喊出来。
        #    注意不能用 get_filename_component(... EXT)：它把 "libusb-1.0.dll.a"
        #    的扩展名算成 ".0.dll.a"（按第一个点切），判不出来。用整体后缀匹配。
        if(KC_LIBUSB_LIBRARY MATCHES "\\.dll\\.a$|\\.lib$")
            message(WARNING
                "MTK LibUsb 直连：只找到导入库 ${KC_LIBUSB_LIBRARY}（不是静态 .a）—— "
                "链接后 exe 在运行时会依赖 libusb-1.0.dll，破坏单文件分发。"
                "要发单文件包请装静态版（ucrt64/mingw64 的 libusb-1.0.a 由 "
                "mingw-w64-*-libusb 提供），或 -DKC_MTK_USB=OFF 关掉直连通道。")
        endif()
    else()
        message(WARNING
            "MTK LibUsb 直连：在 ${KC_TOOLCHAIN_PREFIX} 下没找到 libusb"
            "（头 ${KC_LIBUSB_INCLUDE_DIR} / 库 ${KC_LIBUSB_LIBRARY}）—— "
            "本次构建不启用直连通道，MTK 一律走 usbser/COM 口（功能完整，只是慢一些）。"
            "要启用：pacman -S mingw-w64-ucrt-x86_64-libusb（或在对应工具链下装 libusb）。"
            "显式关掉这个探测：-DKC_MTK_USB=OFF")
    endif()
endif()

if(KC_MTK_USB_AVAILABLE)
    message(STATUS "MTK LibUsb 直连：已启用（${KC_LIBUSB_LIBRARY}）")
else()
    message(STATUS "MTK LibUsb 直连：未启用 —— MTK 只走 usbser/COM 口")
endif()

#  🔴 这个宏必须**按目标**下发（target_compile_definitions），不能用全局
#     add_compile_definitions：只有真正链了 usb-1.0 的目标才允许把宏开到 1，
#     否则别的目标编出对 libusb 符号的引用却没人解 —— 链接期 undefined reference。
#     没拿到这个宏的目标里，源文件用 `#ifndef KC_MTK_USB / #define KC_MTK_USB 0`
#     自动落到空壳实现，一行都不会缺。
#
#  用法：kc_link_mtk_usb(<target>)。没装 libusb 时它是**空操作**（不是错误）。
function(kc_link_mtk_usb _target)
    if(NOT KC_MTK_USB_AVAILABLE)
        return()
    endif()
    target_compile_definitions(${_target} PRIVATE KC_MTK_USB=1)
    # include 路径用 SYSTEM：libusb.h 里有大量 C 风格注释/宏，作为三方头不该
    # 让 -Wall -Wextra -Wpedantic 在我们这边报出噪声。
    target_include_directories(${_target} SYSTEM PRIVATE "${KC_LIBUSB_INCLUDE_DIR}")
    target_link_libraries(${_target} PRIVATE "${KC_LIBUSB_LIBRARY}")
    if(WIN32)
        # libusb 的 Windows 后端用 SetupAPI + cfgmgr32 枚举设备节点。
        # 已经在主目标上链过一遍，重复列无害（CMake 会去重）；这里列是为了让
        # 单测目标也能独立链上（kc-mtkproto-tests 只编 PROTO/DEVICE 子集）。
        target_link_libraries(${_target} PRIVATE setupapi cfgmgr32)
    endif()
endfunction()

# ── EDL 引擎源文件（从 SWT-EDL 移入，命名空间 swt::edl，不做改动）─────────────
# 拆为两层：
#   EDL_CORE_SOURCES — 纯逻辑层（core/storage/oplus），无 transport/protocol/app 依赖，
#                      供 core-tests 单独编译（只链接 Qt6::Core）。
#   EDL_FULL_SOURCES — 在 EDL_CORE_SOURCES 基础上加 transport/protocol/app，
#                      供主程序和 ui-tests 使用。
set(EDL_CORE_SOURCES
    core/Types.h
    core/DeviceIdentity.h        core/DeviceIdentity.cpp
    core/BootSlotSelector.h      core/BootSlotSelector.cpp
    core/EdlMaintenance.h        core/EdlMaintenance.cpp
    core/PartitionProtection.h   core/PartitionProtection.cpp
    # patch XML 值表达式（CRC32 / NUM_DISK_SECTORS）与 IEEE CRC-32：纯逻辑、可单测
    core/PatchExpression.h       core/PatchExpression.cpp
    storage/GptParser.h          storage/GptParser.cpp
    storage/LunCapacity.h        storage/LunCapacity.cpp
    storage/RawProgramParser.h   storage/RawProgramParser.cpp
    storage/RawProgramWriter.h   storage/RawProgramWriter.cpp
    # 备份断点续传：sidecar 状态（几何指纹 + 已完成区间），纯逻辑、可单测
    storage/BackupResume.h       storage/BackupResume.cpp
    # 分区采样校验：挑首尾/片边界/随机点比对，纯逻辑、可单测
    storage/PartitionSampler.h   storage/PartitionSampler.cpp
    storage/SparseImage.h        storage/SparseImage.cpp
    storage/DynamicSuper.h       storage/DynamicSuper.cpp
    storage/SystemVersionReader.h storage/SystemVersionReader.cpp
    # Android OTA payload.bin（CrAU + protobuf manifest）解析与提取
    storage/PayloadParser.h      storage/PayloadParser.cpp
    # OCDT 生成/分析（欧加 TDCO 容器）：纯字节逻辑，供 Android 工具箱与单测共用
    storage/OcdtGenerator.h      storage/OcdtGenerator.cpp
    oplus/OplusVipSession.h      oplus/OplusVipSession.cpp
    # OFP / OPS 固件解包（AES-128-CFB + 三套 MBox 自定义密钥流），纯逻辑、可单测
    oplus/AesCfb.h               oplus/AesCfb.cpp
    oplus/OfpExtractor.h         oplus/OfpExtractor.cpp
    oplus/OpsExtractor.h         oplus/OpsExtractor.cpp
)

set(EDL_FULL_SOURCES
    ${EDL_CORE_SOURCES}
    transport/SerialTransport.h  transport/SerialTransport.cpp
    protocol/Sahara.h            protocol/Sahara.cpp
    protocol/Firehose.h          protocol/Firehose.cpp
    app/EdlWorker.h              app/EdlWorker.cpp
    # 重启后模式确认：观测设备是否真的重新枚举为目标模式（超时不算失败）
    app/PostRebootWatch.h        app/PostRebootWatch.cpp
)

# ── KunClient 核心源文件（新增，命名空间 kc::）─────────────────────────────────
# ── MTK 协议层 ───────────────────────────────────────────────────────────────
#  三组：
#   MTK_PARSER_SOURCES — 纯文本解析（scatter），零 IO 依赖；
#   MTK_PROTO_SOURCES  — 协议层（BROM 回显 / DA 文件 / XFlash 包格式），只依赖
#                        ITransport 抽象 + QSerialPort 实现 → 可接假设备单测；
#   MTK_DEVICE_SOURCES — 走 SetupAPI/cfgmgr32 的设备发现、整机编排、专线程 worker。
set(MTK_PARSER_SOURCES
    kc/mtk/MtkTypes.h
    kc/mtk/ScatterParser.h          kc/mtk/ScatterParser.cpp
)
set(MTK_PROTO_SOURCES
    kc/mtk/MtkTypes.cpp
    kc/mtk/MtkTransport.h           kc/mtk/MtkTransport.cpp
    # LibUsb 直连传输：SerialTransport 的**并列**实现，只依赖 ITransport 抽象
    # （可选依赖 libusb，见上面的 KC_MTK_USB 探测）。放 PROTO 而不是 DEVICE：
    # 归 DEVICE 会让 kc-mtkproto-tests 编不到它，而它本身跟 MtkBrom/MtkXflash
    # 一样是"只认字节流"的一层。消费方是 MtkDeviceSession（DEVICE 层）。
    kc/mtk/MtkUsbTransport.h        kc/mtk/MtkUsbTransport.cpp
    kc/mtk/MtkDaFile.h              kc/mtk/MtkDaFile.cpp
    # 合规占位空壳（原 DA1/DA2 安全补丁实现已于 2027-01-01 移除；仅维持调用点）
    kc/mtk/MtkDaPatch.h             kc/mtk/MtkDaPatch.cpp
    # BROM SLA 协议（密钥由调用方注入，不在仓库中捆绑任何厂商密钥）
    kc/mtk/MtkSla.h                 kc/mtk/MtkSla.cpp
    kc/mtk/MtkBrom.h                kc/mtk/MtkBrom.cpp
    kc/mtk/MtkXflash.h              kc/mtk/MtkXflash.cpp
    # XML（文本）DA 会话：MTK_DA_v6 XML DA 覆盖了一批 XFlash 覆盖不到的新平台。
    # 与 XFlash 共用同一套 12 字节包头（magic/datatype/length），差别只在 payload
    #（二进制命令 vs XML 文本 + NUL）。故单列两个文件。
    # 放 PROTO 而不是 DEVICE：它只依赖 ITransport 抽象，接假设备即可单测。
    kc/mtk/MtkXmlSession.h          kc/mtk/MtkXmlSession.cpp
    kc/mtk/MtkXmlDa.h               kc/mtk/MtkXmlDa.cpp
)
set(MTK_DEVICE_SOURCES
    kc/mtk/MtkDevice.h              kc/mtk/MtkDevice.cpp
    kc/mtk/MtkDeviceSession.h       kc/mtk/MtkDeviceSession.cpp
    kc/mtk/MtkWorker.h              kc/mtk/MtkWorker.cpp
)

# ── MTK 深度功能层（GPT / 备份 / super / 固件包）─────────────────────────────
#  移植自 MTK9400-Pro（GPLv3），只依赖 QtCore + 已有 EDL core（sparse / payload /
#  OFP / Digest），不碰设备协议，单测可以整组独立编译。
set(MTK_FEATURE_SOURCES
    kc/mtk/MtkGpt.h                 kc/mtk/MtkGpt.cpp
    kc/mtk/MtkBackup.h              kc/mtk/MtkBackup.cpp
    kc/mtk/MtkSuperUnpacker.h       kc/mtk/MtkSuperUnpacker.cpp
    kc/mtk/MtkFirmware.h            kc/mtk/MtkFirmware.cpp
)

set(KC_CORE_SOURCES
    kc/config/AppStatePaths.h       kc/config/AppStatePaths.cpp
    kc/config/ClientConfig.h        kc/config/ClientConfig.cpp
    kc/config/AppSettings.h         kc/config/AppSettings.cpp
    # 主题包（2026-10-31）：整套外观的序列化 + 内置预设 + 导入导出
    kc/config/ThemePack.h           kc/config/ThemePack.cpp
    # ── 停更离线版（2.0.6）：网络层 / 账号层 / 环境上报 / 自动更新 / 云端引导
    #    全部移除（作者退圈、服务器关停）。以下保留的是纯本地能力：
    #    Sha256（CNG 摘要）/ Digest（固件校验）/ FirmwareChecksum（校验文件口径）/
    #    SessionLog + LogCollector（本地日志）/ PlatformToolsManager（本地 adb 调用）。
    kc/security/StrObf.h
    # SHA-256/HMAC：走 Windows CNG，避免 QCryptographicHash 把整个 OpenSSL（4.4MB）拉进来
    kc/security/Sha256.h            kc/security/Sha256.cpp
    # AES-256-GCM + HKDF-SHA256：v2 API 报文体加密（同样走 CNG，不引入 OpenSSL）
    kc/security/AesGcm.h            kc/security/AesGcm.cpp
    # 流式摘要（MD5 / SHA-256）：固件校验用，同样走 CNG
    kc/security/Digest.h            kc/security/Digest.cpp
    # 校验文件（.md5 / .sha256）的格式读写口径
    kc/tools/FirmwareChecksum.h     kc/tools/FirmwareChecksum.cpp
    # 固件包完整性预检（2026-10-31）：选包即校，纯逻辑
    kc/tools/FirmwarePrecheck.h     kc/tools/FirmwarePrecheck.cpp
    # B 组（2026-10-31）：恢复现场 / 批量队列 / 分区表对比
    kc/tools/FlashReplay.h          kc/tools/FlashReplay.cpp
    kc/tools/FlashQueue.h           kc/tools/FlashQueue.cpp
    kc/tools/GptDiff.h              kc/tools/GptDiff.cpp
    # 刷机辅助（2026-10-31）：镜像识别 / 设备报告 / 刷机前检查
    kc/tools/ImageProbe.h           kc/tools/ImageProbe.cpp
    kc/tools/DeviceReport.h         kc/tools/DeviceReport.cpp
    kc/tools/PreflightChecks.h      kc/tools/PreflightChecks.cpp
    # 刷机计划预演（2026-10-31）：不碰设备，先算会写哪些扇区、有无重叠
    kc/tools/FlashDryRun.h          kc/tools/FlashDryRun.cpp
    # ── 网络层 / 自动更新（2026-10-31 恢复）──────────────────────────────
    # v2 接口客户端：握手 + HMAC 签名 + 票据下载
    kc/net/ApiClient.h              kc/net/ApiClient.cpp
    # 分段并发下载（2026-11-04）：单连接吞吐受限时按 Range 多段并行，实测快 4 倍
    kc/net/ChunkedDownloader.h      kc/net/ChunkedDownloader.cpp
    # 更新包校验：SHA-256 完整性 + ECDSA P-256 真实性（修 SECURITY.md 的严重问题）
    kc/update/UpdateVerifier.h      kc/update/UpdateVerifier.cpp
    # 自动更新服务（2026-10-31）：检查 → 下载 → 校验 → 外部脚本替换
    kc/update/UpdateService.h       kc/update/UpdateService.cpp
    # 登录态（2026-11-02 恢复云端功能）：token 持久化 / 恢复 / 清除
    kc/auth/AuthSession.h           kc/auth/AuthSession.cpp
    # 全功能订阅（2026-11）：权益值类型 / 线程安全闸门 / 订阅服务 / 旧调用点转发
    kc/billing/Entitlement.h        kc/billing/Entitlement.cpp
    kc/billing/SubscriptionGate.h   kc/billing/SubscriptionGate.cpp
    kc/billing/SubscriptionService.h kc/billing/SubscriptionService.cpp
    kc/auth/MembershipService.h     kc/auth/MembershipService.cpp
    # 记住账号（2026-11-14）：DPAPI 加密落盘，不存明文密码
    kc/auth/RememberedCredentials.h kc/auth/RememberedCredentials.cpp
    # FDL 签名数据的解析口径（十六进制 / Base64）：纯本地，FdlAuthDialog 与
    # XiaomiEdlPage 共用。服务器关停不影响它 —— 签名是用户手工粘贴的。
    kc/auth/SignCodec.h             kc/auth/SignCodec.cpp
    kc/diag/SessionLog.h            kc/diag/SessionLog.cpp
    kc/diag/LogCollector.h          kc/diag/LogCollector.cpp
    # 云端日志上传（2026-11-02 恢复）：收集 → 裁剪 → base64 → POST /api/v2/client/logs
    kc/diag/LogUploadService.h      kc/diag/LogUploadService.cpp
    # 环境检测上报（2026-11-02 恢复）：匿名 challenge + HMAC 上报，只报不判
    kc/security/EnvReportService.h  kc/security/EnvReportService.cpp
    # 刷机记录（2026-10-29）：每次写入/擦除/回读的成败落盘 + CSV 导出
    kc/diag/FlashHistory.h          kc/diag/FlashHistory.cpp
    # 刷机年度报告聚合（2026-11-14）：写入/擦除/连胜/机型足迹，纯统计
    kc/diag/FlashStats.h            kc/diag/FlashStats.cpp
    # 成就徽章判定（2026-11-14）：只吃 FlashStats，不落「已解锁」盘
    kc/diag/Achievements.h          kc/diag/Achievements.cpp
    # 刷机前自动备份（GPT + 关键分区，2026-10-31）：纯逻辑，不碰设备/UI
    kc/diag/PreFlashBackup.h        kc/diag/PreFlashBackup.cpp
    # 一键诊断包：最近日志 + system-info.txt → zip（依赖下面的 ZipWriter）
    kc/diag/DiagnosticBundle.h      kc/diag/DiagnosticBundle.cpp
    # 极简 ZIP（method 0 = stored）：诊断包用，不引 zlib/QuaZip
    kc/tools/ZipWriter.h            kc/tools/ZipWriter.cpp
    # 极简 ZIP 解压（stored + deflate）：平台工具包 tools.zip 用，复用已链的 zlib
    kc/tools/ZipReader.h            kc/tools/ZipReader.cpp
    # 分区表导出的 CSV / 等宽文本口径（Excel BOM、RFC4180、CJK 对齐）
    kc/tools/TextTable.h            kc/tools/TextTable.cpp
    # 快捷指令的数据模型 / 文本序列化 / 执行编排（纯逻辑，只依赖 QtCore）
    kc/tools/ShortcutModel.h        kc/tools/ShortcutModel.cpp
    # XML → GPT 自动绑定匹配器（纯逻辑，只依赖 QtCore + std::function）
    kc/tools/XmlAutoBind.h          kc/tools/XmlAutoBind.cpp
    # 小米线刷脚本：动态发现 flash_all*.bat + 自动清除检测代码（只留刷写命令）
    kc/tools/XiaomiFlashScript.h    kc/tools/XiaomiFlashScript.cpp
    kc/tools/PlatformToolsManager.h kc/tools/PlatformToolsManager.cpp
    kc/tools/ResourcePack.h        kc/tools/ResourcePack.cpp
    # 「引导未上报分区大小」补偿链：换二进制 / 加 --force 逐个重试
    kc/tools/FastbootSizeFallback.h kc/tools/FastbootSizeFallback.cpp
    # adb 侧读真实 GPT：dd 磁盘头 → GptParser（fastboot 协议没有读分区命令）
    kc/tools/AdbGptReader.h         kc/tools/AdbGptReader.cpp
    kc/devices/DeviceWatcher.h      kc/devices/DeviceWatcher.cpp
    # 「小米字库牌子」的离线逻辑（解析 INFO: ufs/emmc 行、厂牌表、引导文件发现、9008 端口指纹）
    kc/devices/StorageBrandProbe.h  kc/devices/StorageBrandProbe.cpp
    kc/devices/StorageBrandRunner.h kc/devices/StorageBrandRunner.cpp
    kc/devices/UsbDeviceNotifier.h  kc/devices/UsbDeviceNotifier.cpp
    # 连接状态粘滞（纯逻辑，头文件实现）：设备主页防「一会儿连一会儿断」
    kc/devices/UsbStateStickiness.h
    ${MTK_PARSER_SOURCES}
    ${MTK_PROTO_SOURCES}
    ${MTK_DEVICE_SOURCES}
    ${MTK_FEATURE_SOURCES}
    kc/version.h
    # 云端引导目录（2026-11-17）：官方渠道链接清单的解析 + 内置兜底
    # （不是引导文件本体、也不分发 —— 仅「品牌/机型 → 官方下载页」）
    kc/cloud/FirmwareCatalog.h      kc/cloud/FirmwareCatalog.cpp
    # 今日刷机黄历（2026-11-17）：日期做种子、同一天全网一致的娱乐签（确定性）
    kc/diag/Fortune.h               kc/diag/Fortune.cpp
)

# ── UI 源文件 ─────────────────────────────────────────────────────────────────
#  2026-11 批次 1：移除 iOS 液态玻璃/灵动岛/控制台壳组件，改为简洁现代浅色风。
set(UI_SOURCES
    ui/MainShell.h                ui/MainShell.cpp
    ui/ShellStatus.h              ui/ShellStatus.cpp
    ui/theme/ThemeManager.h       ui/theme/ThemeManager.cpp
    ui/theme/Motion.h             ui/theme/Motion.cpp
    # EDL 内嵌旧窗（用户要求把 EDL 改回 git HEAD 的原始老版本）
    ui/MainWindow.h                ui/MainWindow.cpp
    ui/widgets/GlassMenu.h         ui/widgets/GlassMenu.cpp
    ui/widgets/GlassPanel.h        ui/widgets/GlassPanel.cpp
    ui/widgets/LiquidGlass.h       ui/widgets/LiquidGlass.cpp
    ui/widgets/NotificationBar.h  ui/widgets/NotificationBar.cpp
    ui/widgets/ToolProgressBar.h  ui/widgets/ToolProgressBar.cpp
    ui/widgets/LogView.h          ui/widgets/LogView.cpp
    ui/widgets/UiKit.h            ui/widgets/UiKit.cpp
    ui/widgets/AppIcons.h         ui/widgets/AppIcons.cpp
    ui/widgets/SvgPath.h          ui/widgets/SvgPath.cpp
    ui/widgets/ToolMenu.h         ui/widgets/ToolMenu.cpp
    ui/widgets/SegmentedControl.h ui/widgets/SegmentedControl.cpp
    ui/widgets/TableEmptyHint.h   ui/widgets/TableEmptyHint.cpp
    # 刷机成功庆祝（2026-11-14）：彩带粒子浮层 + 提示音（winmm，系统 DLL）+ 宠物喂养
    ui/widgets/ConfettiOverlay.h  ui/widgets/ConfettiOverlay.cpp
    ui/widgets/PetWidget.h        ui/widgets/PetWidget.cpp
    # 成就徽章自绘控件（2026-11-14）：圆形徽章 + AppIcons 字形，解锁/未解锁两态
    ui/widgets/AchievementBadge.h ui/widgets/AchievementBadge.cpp
    ui/widgets/UpdateCheck.h      ui/widgets/UpdateCheck.cpp
    ui/pages/BasePage.h             ui/pages/BasePage.cpp
    ui/pages/EdlFlashPage.h         ui/pages/EdlFlashPage.cpp
    ui/pages/DeviceHomePage.h       ui/pages/DeviceHomePage.cpp
    ui/pages/AppManagerPage.h       ui/pages/AppManagerPage.cpp
    ui/pages/FileTransferPage.h     ui/pages/FileTransferPage.cpp
    ui/pages/ScreenMirrorPage.h     ui/pages/ScreenMirrorPage.cpp
    ui/pages/SettingsPage.h         ui/pages/SettingsPage.cpp
    ui/pages/CloudDriverPage.h      ui/pages/CloudDriverPage.cpp
    ui/pages/AboutPage.h            ui/pages/AboutPage.cpp
    ui/pages/FastbootFlashPage.h    ui/pages/FastbootFlashPage.cpp
    ui/pages/PayloadPage.h          ui/pages/PayloadPage.cpp
    ui/pages/AndroidToolsPage.h     ui/pages/AndroidToolsPage.cpp
    ui/pages/CommandConsolePage.h   ui/pages/CommandConsolePage.cpp
    ui/pages/OnePlusFlashPage.h     ui/pages/OnePlusFlashPage.cpp
    ui/pages/XiaomiEdlPage.h        ui/pages/XiaomiEdlPage.cpp
    ui/pages/XiaomiFastbootPage.h   ui/pages/XiaomiFastbootPage.cpp
    ui/pages/VisualFlashPage.h      ui/pages/VisualFlashPage.cpp
    ui/pages/MtkFlashPage.h         ui/pages/MtkFlashPage.cpp
    ui/pages/BatchFlashPage.h       ui/pages/BatchFlashPage.cpp
)

# ── 对话框源文件 ─────────────────────────────────────────────────────────────
set(DIALOG_SOURCES
    ui/dialogs/DialogAsync.h
    ui/dialogs/AnimatedDialog.h      ui/dialogs/AnimatedDialog.cpp
    ui/dialogs/GlassDialog.h         ui/dialogs/GlassDialog.cpp
    ui/dialogs/ThemedMessageBox.h    ui/dialogs/ThemedMessageBox.cpp
    ui/dialogs/EraseConfirmDialog.h  ui/dialogs/EraseConfirmDialog.cpp
    ui/dialogs/FlashHistoryDialog.h  ui/dialogs/FlashHistoryDialog.cpp
    ui/dialogs/FdlAuthDialog.h       ui/dialogs/FdlAuthDialog.cpp
    ui/dialogs/LoginDialog.h        ui/dialogs/LoginDialog.cpp
    ui/dialogs/AppealDialog.h       ui/dialogs/AppealDialog.cpp
    ui/dialogs/LogUploadDialog.h    ui/dialogs/LogUploadDialog.cpp
    ui/dialogs/FeedbackDialog.h     ui/dialogs/FeedbackDialog.cpp
    ui/dialogs/WelcomeDialog.h     ui/dialogs/WelcomeDialog.cpp
    ui/dialogs/DisclaimerDialog.h  ui/dialogs/DisclaimerDialog.cpp
    ui/dialogs/ComplianceConfirmDialog.h ui/dialogs/ComplianceConfirmDialog.cpp
    ui/dialogs/LoaderPickerDialog.h        ui/dialogs/LoaderPickerDialog.cpp
    ui/dialogs/PackageImageListDialog.h    ui/dialogs/PackageImageListDialog.cpp
    ui/dialogs/CheckoutDialog.h     ui/dialogs/CheckoutDialog.cpp
    ui/dialogs/SubscriptionUpsellDialog.h ui/dialogs/SubscriptionUpsellDialog.cpp
    # 刷机年度报告海报（2026-11-14）：吃 FlashStats 画 Wrapped 式竖版海报，可存 PNG
    ui/dialogs/FlashWrappedDialog.h  ui/dialogs/FlashWrappedDialog.cpp
    # 设备体检报告（2026-11-14）：六维雷达 + 综合评分，只吃页面已采集读数
    ui/dialogs/HealthReportDialog.h  ui/dialogs/HealthReportDialog.cpp
    # 云端引导（2026-11-17）：官方固件获取途径（云端目录，仅官方链接）
    # + 本地一键提取向导（firehose 候选 / 欧加 OPPO VIP 三件套识别，全程本地）
    ui/dialogs/CloudGuideDialog.h     ui/dialogs/CloudGuideDialog.cpp
    # 今日刷机黄历（2026-11-17）：About 页入口的娱乐签——纯本地、确定性日期种子
    ui/dialogs/FortuneDialog.h        ui/dialogs/FortuneDialog.cpp
    # 登录门禁（2026-11-14）：未订阅/未登录时的软门禁弹窗
    ui/dialogs/LoginGate.h            ui/dialogs/LoginGate.cpp
    # 订阅操作窗：订阅页删除后，续费/兑换/试用/订单都在这里（状态栏右下角点开）
    ui/dialogs/SubscriptionDialog.h  ui/dialogs/SubscriptionDialog.cpp
)

# ── CLI 源文件（headless NDJSON 模式）──────────────────────────────────────────
set(CLI_SOURCES
    cli/HeadlessController.h      cli/HeadlessController.cpp
    cli/StdinReader.h             cli/StdinReader.cpp
    cli/HeadlessMain.cpp
)

# ── 资源 ──────────────────────────────────────────────────────────────────────
set(RESOURCE_FILES
    resources/resources.qrc
)

# ── 主可执行文件 ──────────────────────────────────────────────────────────────
qt_add_executable(KunClient WIN32
    main.cpp
    ${EDL_FULL_SOURCES}
    ${KC_CORE_SOURCES}
    ${UI_SOURCES}
    ${DIALOG_SOURCES}
    ${CLI_SOURCES}
    ${RESOURCE_FILES}
    resources/app.rc              # exe 图标 + Windows 版本信息（资源管理器/任务栏）
)

# ── Y700 一键免解 Root：无界面引擎（供 Rust 版快捷功能调用）──────────────────
#   引擎本体从 Y700Remote cold v3.2.3 移植，已随旧版发布；这里只恢复引擎，
#   不注册 Y700RootPage / Y700DownloadPage，也不创建任何窗口。
#   Rust 侧通过 NDJSON stdout 读日志、阶段、进度和最终结果。
file(GLOB ROOT_ENGINE_SOURCES CONFIGURE_DEPENDS
    ${CMAKE_CURRENT_SOURCE_DIR}/kc/root/*.cpp
    ${CMAKE_CURRENT_SOURCE_DIR}/kc/root/img/*.cpp
    ${CMAKE_CURRENT_SOURCE_DIR}/kc/root/avb/*.cpp
    ${CMAKE_CURRENT_SOURCE_DIR}/kc/root/flow/*.cpp)
add_executable(kun-root-cli
    cli/RootHeadlessMain.cpp
    cli/RootHeadlessPlatformTools.cpp
    ${ROOT_ENGINE_SOURCES}
    # 只带 Root 流程真正需要的 EDL 层；PayloadParser/OFP 等重型解析不进这个 exe
    core/DeviceIdentity.cpp
    core/BootSlotSelector.cpp
    storage/GptParser.cpp
    storage/LunCapacity.cpp
    transport/SerialTransport.cpp
    protocol/Sahara.cpp
    protocol/Firehose.cpp
    kc/config/AppSettings.cpp
    kc/config/AppStatePaths.cpp
    kc/security/Sha256.cpp
    kc/security/Digest.cpp
)
target_include_directories(kun-root-cli PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
target_link_libraries(kun-root-cli PRIVATE
    Qt6::Core
    Qt6::SerialPort
    z
    bcrypt
    setupapi
    cfgmgr32
)

# ── Android 平台工具随包分发：复制 resources/platform-tools → exe 旁 platform-tools\ ──
#  安装器 payload 的 `--dir <目标相对路径>=<源目录>` 决定了「安装根下必须有一个平级的
#  platform-tools\ 目录」；构建目录 / 安装根 / 绿色版三处口径保持一致
#  （PlatformToolsManager 按 <exe目录>\platform-tools 找随包工具，见
#  kc/tools/PlatformToolsManager.cpp）。
#  adb/fastboot + 两个 AdbWin*.dll 约 7.4 MiB，用 stamp 文件避免每次 ninja 都全量复制。
file(GLOB_RECURSE PLATFORM_TOOLS_RESOURCE_FILES CONFIGURE_DEPENDS
    ${CMAKE_CURRENT_SOURCE_DIR}/resources/platform-tools/*)
set(PLATFORM_TOOLS_RESOURCE_STAMP ${CMAKE_CURRENT_BINARY_DIR}/platform-tools-resources.stamp)
add_custom_command(OUTPUT ${PLATFORM_TOOLS_RESOURCE_STAMP}
    COMMAND ${CMAKE_COMMAND} -E remove_directory $<TARGET_FILE_DIR:KunClient>/platform-tools
    COMMAND ${CMAKE_COMMAND} -E copy_directory
            ${CMAKE_CURRENT_SOURCE_DIR}/resources/platform-tools
            $<TARGET_FILE_DIR:KunClient>/platform-tools
    COMMAND ${CMAKE_COMMAND} -E touch ${PLATFORM_TOOLS_RESOURCE_STAMP}
    DEPENDS ${PLATFORM_TOOLS_RESOURCE_FILES}
    COMMENT "复制 Android 平台工具（adb/fastboot）到输出目录"
    VERBATIM)
add_custom_target(kc-platform-tools-resources ALL DEPENDS ${PLATFORM_TOOLS_RESOURCE_STAMP})
add_dependencies(kc-platform-tools-resources KunClient)

# ── scrcpy 投屏包随包分发：复制 resources/scrcpy → exe 旁 scrcpy\ ──────────────
#  为什么必须随包：投屏页优先查 %LOCALAPPDATA%\KunClientState\cache\scrcpy，
#  查不到才看 <exe目录>\scrcpy（见 ui/pages/ScreenMirrorPage.cpp::onActivated），
#  而缓存目录在新机器上是空的 —— 以前用户点开投屏页只能从云端拉 ~11 MB。
#  源目录来自 _archive/server/assets/scrcpy.zip 解压（去掉顶层 scrcpy-win64-v4.1/），
#  约 17.6 MiB；同样用 stamp 文件避免每次 ninja 全量复制。
file(GLOB_RECURSE SCRCPY_RESOURCE_FILES CONFIGURE_DEPENDS
    ${CMAKE_CURRENT_SOURCE_DIR}/resources/scrcpy/*)
set(SCRCPY_RESOURCE_STAMP ${CMAKE_CURRENT_BINARY_DIR}/scrcpy-resources.stamp)
add_custom_command(OUTPUT ${SCRCPY_RESOURCE_STAMP}
    COMMAND ${CMAKE_COMMAND} -E remove_directory $<TARGET_FILE_DIR:KunClient>/scrcpy
    COMMAND ${CMAKE_COMMAND} -E copy_directory
            ${CMAKE_CURRENT_SOURCE_DIR}/resources/scrcpy
            $<TARGET_FILE_DIR:KunClient>/scrcpy
    COMMAND ${CMAKE_COMMAND} -E touch ${SCRCPY_RESOURCE_STAMP}
    DEPENDS ${SCRCPY_RESOURCE_FILES}
    COMMENT "复制 scrcpy 投屏包到输出目录"
    VERBATIM)
add_custom_target(kc-scrcpy-resources ALL DEPENDS ${SCRCPY_RESOURCE_STAMP})
add_dependencies(kc-scrcpy-resources KunClient)

target_include_directories(KunClient PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})

target_link_libraries(KunClient PRIVATE
    Qt6::Core
    Qt6::Widgets
    Qt6::SerialPort
    Qt6::Xml
    Qt6::Network
    ${KC_COMPRESSION_LIBS}
    z                         # zlib：ZipReader deflate 解压（平台工具包 tools.zip）
)

# ── Win32 系统库（kc:: DPAPI / EnvInspector / WMI 用）──────────────────────────
if(WIN32)
    # bcrypt：kc::crypto::Sha256 用 Windows CNG 做 SHA-256/HMAC（替掉 QCryptographicHash
    # 对 OpenSSL 的强依赖，单文件产物省 4.4MB）。
    # cfgmgr32：MTK 设备枚举用 CM_Get_Parent 读父设备。
    # mfplat/mfreadwrite/mfuuid：视频动态背景走 Windows Media Foundation 解码
    # （MFStartup / IMFSourceReader / RGB32 输出），不需要 Qt6::Multimedia。
    target_link_libraries(KunClient PRIVATE crypt32 bcrypt advapi32 iphlpapi wbemuuid ole32 oleaut32 setupapi cfgmgr32 mfplat mfreadwrite mfuuid winmm)
    if(KC_FORCE_STATIC_DEPS)
        # ── 静态依赖按拓扑序前置（依赖者在前，被依赖者在后）──────────────────
        #  Qt 传递依赖（freetype/openssl/…）会被 CMake 放到链接行末尾，其自身依赖
        #  （bz2/brotli/png/zlib/glib…）必须在它们之后；MinGW 链接器只向右解析，
        #  所以整组静态库在这里显式前置，末尾的重复项无害。
        set(KC_STATIC_DEP_LIBS
            harfbuzz freetype graphite2
            glib-2.0 intl iconv
            pcre2-16 pcre2-8
            b2 bz2 lzma
            png16 z
            brotlicommon brotlidec
            zstd
        )
        foreach(_l ${KC_STATIC_DEP_LIBS})
            find_library(KC_ST_${_l} NAMES ${_l} REQUIRED)
            list(APPEND KC_STATIC_DEP_TARGETS ${KC_ST_${_l}})
        endforeach()
        # ── OpenSSL：默认链接，KC_DROP_OPENSSL=ON 时整组丢掉 ───────────────
        #  🔴 实测（2026-10-11）：收益为 0 —— ld 对静态归档按「被引用才拉取成员」
        #  处理，QtNetwork 走 Schannel 后端、代码里也没有任何 include <openssl/...>，
        #  所以 libcrypto.a/libssl.a 从未真正链进 exe（开/关前后字节数一模一样）。
        #  保留此开关只为防未来误链 OpenSSL 后体积回涨时关掉它。
        if(KC_DROP_OPENSSL)
            message(STATUS "KC_DROP_OPENSSL=ON：不链接 OpenSSL（依赖 Schannel TLS 后端）")
        else()
            find_package(OpenSSL REQUIRED)
            target_link_libraries(KunClient PRIVATE OpenSSL::SSL OpenSSL::Crypto)
        endif()
        target_link_libraries(KunClient PRIVATE ${KC_STATIC_DEP_TARGETS})
    endif()
    target_link_libraries(KunClient PRIVATE ws2_32 rpcrt4)
endif()

# MTK LibUsb 直连（可选）：装了 libusb 就往主程序里编，没装就是空操作。
kc_link_mtk_usb(KunClient)

# ── 编译选项 ──────────────────────────────────────────────────────────────────
if(MSVC)
    target_compile_options(KunClient PRIVATE /W4 /permissive- /utf-8)
    target_compile_definitions(KunClient PRIVATE _CRT_SECURE_NO_WARNINGS)
    if(NOT QT6_IS_SHARED_LIBS_BUILD)
        set_property(TARGET KunClient PROPERTY MSVC_RUNTIME_LIBRARY "MultiThreaded")
        target_compile_options(KunClient PRIVATE /O1 /Gy /Gw)
        target_link_options(KunClient PRIVATE /OPT:REF /OPT:ICF)
    endif()
else()
    # MinGW GCC
    target_compile_options(KunClient PRIVATE -Wall -Wextra -Wpedantic)
    # Release：静态链接 GCC 运行时；静态 Qt 构建时整体 -static（真单文件）
    if(CMAKE_BUILD_TYPE STREQUAL "Release")
        if(QT6_IS_SHARED_LIBS_BUILD)
            target_link_options(KunClient PRIVATE -static-libgcc -static-libstdc++)
        else()
            target_link_options(KunClient PRIVATE -static)
        endif()
    endif()
    # ── 体积优化（KC_SIZE_OPT）────────────────────────────────────────────────
    #  -Os：按体积优化；-ffunction-sections/-fdata-sections + --gc-sections：
    #  让链接器丢掉未被引用的函数/数据段。注意 Qt/moc 生成的代码也在本目标里，
    #  所以 moc 产物同样受益。判据：编完跑 --netcheck + UI 冒烟。
    if(KC_SIZE_OPT)
        target_compile_options(KunClient PRIVATE -Os -ffunction-sections -fdata-sections)
        target_link_options(KunClient PRIVATE -Wl,--gc-sections)
    endif()
endif()

# ── 静态 Qt 构建时导入：Windows 平台插件 + 原生样式插件 + 🔴 TLS 后端 ──────────
#  TLS 后端是**联网功能的硬依赖**：静态构建下插件靠 qt_import_plugins 编译期导入，
#  漏了它 QSslSocket::supportsSsl() 恒为 false → 登录/所有 HTTPS 请求一律
#  "TLS initialization failed"（界面显示「无法连接服务器」）。
#  优先 Schannel（Windows 原生，不必再链 OpenSSL），其次 OpenSSL 后端。
if(NOT QT6_IS_SHARED_LIBS_BUILD)
    set(KC_STATIC_PLUGINS Qt6::QWindowsIntegrationPlugin)
    if(TARGET Qt6::QModernWindowsStylePlugin)
        list(APPEND KC_STATIC_PLUGINS Qt6::QModernWindowsStylePlugin)
    endif()
    if(TARGET Qt6::QSchannelBackendPlugin)
        list(APPEND KC_STATIC_PLUGINS Qt6::QSchannelBackendPlugin)
    elseif(TARGET Qt6::QTlsBackendOpenSSLPlugin)
        list(APPEND KC_STATIC_PLUGINS Qt6::QTlsBackendOpenSSLPlugin)
    else()
        message(WARNING "静态构建：找不到任何 TLS 后端插件，HTTPS 将不可用（登录必失败）")
    endif()

    # 🔴 图片格式插件（2026-10-12 修「自定义背景失效」）：
    #   QtGui 只内建 png/bmp/pbm/pgm/ppm/xbm/xpm —— **jpg/jpeg/gif/ico 全靠插件**。
    #   上面的 NO_DEFAULT 会连「默认插件集」一起关掉，于是 QImage::load()
    #   对 jpg/gif 一律失败，而背景加载链是静默失败 → 用户选任何 jpg 壁纸都「没反应」
    #   （实测：发布的静态包 2.0.0.3 里 png 壁纸有色像素 4128 个，jpg/gif 均为 0）。
    foreach(_kc_img_plugin Qt6::QJpegPlugin Qt6::QGifPlugin Qt6::QICOPlugin)
        if(TARGET ${_kc_img_plugin})
            list(APPEND KC_STATIC_PLUGINS ${_kc_img_plugin})
        else()
            message(WARNING "静态构建：缺少图片格式插件 ${_kc_img_plugin}（jpg/gif 壁纸将无法显示）")
        endif()
    endforeach()

    qt_import_plugins(KunClient
        NO_DEFAULT
        INCLUDE ${KC_STATIC_PLUGINS}
    )
endif()

# ── 产物属性 ──────────────────────────────────────────────────────────────────
set_target_properties(KunClient PROPERTIES
    OUTPUT_NAME "KunClient"
    WIN32_EXECUTABLE TRUE
)

# ── 版本信息（Windows exe 属性）──────────────────────────────────────────────
if(WIN32)
    set_target_properties(KunClient PROPERTIES
        VERSION ${PROJECT_VERSION}
        PRODUCTNAME "KunClient"
        COMPANYNAME "KunAwa"
        LEGALCOPYRIGHT "Copyright (C) 2026 KunAwa. All rights reserved."
        FILEDESCRIPTION "KunClient"
    )
endif()

# ── 安装 ──────────────────────────────────────────────────────────────────────
install(TARGETS KunClient
    BUNDLE DESTINATION .
    RUNTIME DESTINATION bin
)

# ── 测试 ──────────────────────────────────────────────────────────────────────
include(CTest)
if(BUILD_TESTING)
    # 核心逻辑测试（无 UI/协议/传输依赖）
    add_executable(kc-core-tests
        tests/GptParserTest.cpp
        ${EDL_CORE_SOURCES}
        kc/security/Sha256.cpp
        kc/security/Digest.cpp
    )
    target_include_directories(kc-core-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-core-tests PRIVATE Qt6::Core bcrypt ${KC_COMPRESSION_LIBS})
    if(MSVC)
        target_compile_options(kc-core-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-core-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME core-tests COMMAND kc-core-tests)

    # 免合并 super 测试：合成 META 包（super_meta + super_def + 镜像）覆盖布局发现、
    # nvId 指针、触发条件（缺失 / 0 字节占位）与 extent 计划生成。每个测试文件自带
    # main()，与 core-tests 分开链接。
    add_executable(kc-dynsuper-tests
        tests/DynamicSuperTest.cpp
        storage/DynamicSuper.cpp
        storage/RawProgramParser.cpp
        storage/SparseImage.cpp
        kc/security/Sha256.cpp
    )
    target_include_directories(kc-dynsuper-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-dynsuper-tests PRIVATE Qt6::Core bcrypt)
    if(MSVC)
        target_compile_options(kc-dynsuper-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-dynsuper-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME dynsuper-tests COMMAND kc-dynsuper-tests)

    # EDL 维护操作纯逻辑测试（BCB 载荷 / devinfo 解锁字节 / 预设名单 / GPT 命名）
    add_executable(kc-maintenance-tests
        tests/EdlMaintenanceTest.cpp
        core/EdlMaintenance.cpp
        core/PartitionProtection.cpp
    )
    target_include_directories(kc-maintenance-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-maintenance-tests PRIVATE Qt6::Core)
    if(MSVC)
        target_compile_options(kc-maintenance-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-maintenance-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME maintenance-tests COMMAND kc-maintenance-tests)

    # LUN 容量解析测试（NUM_DISK_SECTORS 表达式 + getstorageinfo 三种响应形态）
    add_executable(kc-luncapacity-tests
        tests/LunCapacityTest.cpp
        storage/LunCapacity.cpp
    )
    target_include_directories(kc-luncapacity-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-luncapacity-tests PRIVATE Qt6::Core)
    if(MSVC)
        target_compile_options(kc-luncapacity-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-luncapacity-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME luncapacity-tests COMMAND kc-luncapacity-tests)

    # 「小米字库牌子」离线逻辑测试（INFO: ufs/emmc 解析 / 厂牌表 / 引导文件发现）。
    # 只链 Qt6::Core + SerialPort —— 探测流程（Sahara + NOP）要真机，不进单测。
    add_executable(kc-storagebrand-tests
        tests/StorageBrandTest.cpp
        kc/devices/StorageBrandProbe.cpp
    )
    target_include_directories(kc-storagebrand-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-storagebrand-tests PRIVATE Qt6::Core Qt6::SerialPort)
    if(MSVC)
        target_compile_options(kc-storagebrand-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-storagebrand-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME storagebrand-tests COMMAND kc-storagebrand-tests)

    # 云端引导目录解析测试（2026-11-17）：非 https 丢弃 / 去重 / 100 条上限 /
    # 顶层形态校验 / 内置清单自检（离线用户全指望内置清单）。纯逻辑，只链 Qt6::Core。
    add_executable(kc-firmwarecatalog-tests
        tests/FirmwareCatalogTest.cpp
        kc/cloud/FirmwareCatalog.cpp
    )
    target_include_directories(kc-firmwarecatalog-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-firmwarecatalog-tests PRIVATE Qt6::Core)
    if(MSVC)
        target_compile_options(kc-firmwarecatalog-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-firmwarecatalog-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME firmwarecatalog-tests COMMAND kc-firmwarecatalog-tests)

    # 今日刷机黄历（2026-11-17）：日期种子确定性 / 档位与指数一致 / 宜忌去重。
    # 纯逻辑、只链 Qt6::Core。
    add_executable(kc-fortune-tests
        tests/FortuneTest.cpp
        kc/diag/Fortune.cpp
    )
    target_include_directories(kc-fortune-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-fortune-tests PRIVATE Qt6::Core)
    if(MSVC)
        target_compile_options(kc-fortune-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-fortune-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME fortune-tests COMMAND kc-fortune-tests)

    # OCDT 生成/分析测试（TDCO 头 / geyixue 配置块 / 两块平台 OSIG 差异 / 三种变体）
    add_executable(kc-ocdt-tests
        tests/OcdtGeneratorTest.cpp
        storage/OcdtGenerator.cpp
    )
    target_include_directories(kc-ocdt-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-ocdt-tests PRIVATE Qt6::Core)
    if(MSVC)
        target_compile_options(kc-ocdt-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-ocdt-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME ocdt-tests COMMAND kc-ocdt-tests)

    # USB 连接状态粘滞测试（保持期 / 连续确认 / 模式切换立即采纳 / 手动清零）
    add_executable(kc-usbsticky-tests
        tests/UsbStateStickinessTest.cpp
    )
    target_include_directories(kc-usbsticky-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-usbsticky-tests PRIVATE Qt6::Core)
    if(MSVC)
        target_compile_options(kc-usbsticky-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-usbsticky-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME usbsticky-tests COMMAND kc-usbsticky-tests)

    # 备份断点续传：区间合并 / 几何指纹校验 / sidecar 损坏容错
    add_executable(kc-backupresume-tests
        tests/BackupResumeTest.cpp
        storage/BackupResume.cpp
    )
    target_include_directories(kc-backupresume-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-backupresume-tests PRIVATE Qt6::Core)
    if(MSVC)
        target_compile_options(kc-backupresume-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-backupresume-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME backupresume-tests COMMAND kc-backupresume-tests)

    # 分区采样校验计划：首尾覆盖 / 越界防护 / 合并无重叠 / 固定种子可复现
    add_executable(kc-sampler-tests
        tests/PartitionSamplerTest.cpp
        storage/PartitionSampler.cpp
    )
    target_include_directories(kc-sampler-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-sampler-tests PRIVATE Qt6::Core)
    if(MSVC)
        target_compile_options(kc-sampler-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-sampler-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME sampler-tests COMMAND kc-sampler-tests)

    # 重启后模式确认：目标映射 / 超时语义（超时≠失败）/ 取消响应
    add_executable(kc-rebootwatch-tests
        tests/PostRebootWatchTest.cpp
        app/PostRebootWatch.cpp
        kc/devices/DeviceWatcher.cpp
    )
    target_include_directories(kc-rebootwatch-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-rebootwatch-tests PRIVATE Qt6::Core Qt6::SerialPort setupapi cfgmgr32)
    if(MSVC)
        target_compile_options(kc-rebootwatch-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-rebootwatch-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME rebootwatch-tests COMMAND kc-rebootwatch-tests)

    # OFP / OPS 解包测试（AES 向量 / 密钥派生 / MTK·QC OFP 合成样本 / OPS 三套 MBox）
    add_executable(kc-oplus-tests
        tests/OplusPackageTest.cpp
        oplus/AesCfb.cpp
        oplus/OfpExtractor.cpp
        oplus/OpsExtractor.cpp
        kc/security/Digest.cpp
    )
    target_include_directories(kc-oplus-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-oplus-tests PRIVATE Qt6::Core bcrypt)
    if(MSVC)
        target_compile_options(kc-oplus-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-oplus-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME oplus-tests COMMAND kc-oplus-tests)

    # Android OTA payload.bin（CrAU）解析与提取：REPLACE / BZ / XZ / ZSTD / ZERO / 增量拒绝
    add_executable(kc-payload-tests
        tests/PayloadParserTest.cpp
        storage/PayloadParser.cpp
    )
    target_include_directories(kc-payload-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-payload-tests PRIVATE Qt6::Core ${KC_COMPRESSION_LIBS})
    if(MSVC)
        target_compile_options(kc-payload-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-payload-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME payload-tests COMMAND kc-payload-tests)

    # EDL 假设备回归：不打开串口，覆盖 RAW 预检和擦除哨兵可信度/取消终态。
    add_executable(kc-edlproto-tests
        tests/EdlProtocolTest.cpp
        ${EDL_FULL_SOURCES}
        kc/security/Sha256.cpp
        # OFP 解包用 kc::crypto::hashBytes 做密钥派生（MD5），必须一起链
        kc/security/Digest.cpp
        # 2026-10-18：EdlWorker 的分片大小改成读 AppSettings::edlSliceBytes()（兼容模式），
        # 这两个源文件必须一起链进来，否则 undefined reference。
        kc/config/AppSettings.cpp
        kc/config/AppStatePaths.cpp
        # EdlWorker 的重启收尾会短暂观测设备重新枚举（PostRebootWatch），
        # 这两个源文件因此成为 EDL 全量源的传递依赖，必须一起链。
        app/PostRebootWatch.cpp
        kc/devices/DeviceWatcher.cpp
    )
    target_include_directories(kc-edlproto-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-edlproto-tests PRIVATE Qt6::Core Qt6::SerialPort bcrypt
        setupapi cfgmgr32 ${KC_COMPRESSION_LIBS})
    add_test(NAME edlproto-tests COMMAND kc-edlproto-tests)

    # MTK scatter 解析测试（纯逻辑：经典 .txt + v6 XML + 错误路径）
    add_executable(kc-mtk-tests
        tests/ScatterParserTest.cpp
        ${MTK_PARSER_SOURCES}
    )
    target_include_directories(kc-mtk-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-mtk-tests PRIVATE Qt6::Core)
    if(MSVC)
        target_compile_options(kc-mtk-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-mtk-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME mtk-tests COMMAND kc-mtk-tests)

    # MTK 协议测试：接「假设备」（MockMtkDevice）把 BROM 回显 / DA 文件 /
    # XFlash 包格式测穿。本机没有 MTK 真机，这是能拿到的最高强度验证。
    # 单列一个目标是因为每个测试文件自带 main()。
    add_executable(kc-mtkproto-tests
        tests/MtkProtocolTest.cpp
        ${MTK_PROTO_SOURCES}
        # MtkTransport 的波特率 / 包间隔改成读 AppSettings（COM 速率 / 兼容模式）。
        kc/config/AppSettings.cpp
        kc/config/AppStatePaths.cpp
        # MtkDaPatch 的 MD5/SHA-1/SHA-256 走 CNG Digest（Windows 自带）。
        kc/security/Digest.cpp
    )
    target_include_directories(kc-mtkproto-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    # SerialPort：BromSession::openSerial 引用 SerialTransport（即便单测走假设备，
    # 该函数仍会被编进目标文件，符号必须能解析）。
    target_link_libraries(kc-mtkproto-tests PRIVATE Qt6::Core Qt6::SerialPort bcrypt)
    # MTK_PROTO_SOURCES 现在含 MtkUsbTransport.cpp —— 装了 libusb 就必须在这里也把
    # 它链上（否则该目标对 libusb_* 有引用却没人解）。没装就是空操作。
    # 🔴 注意：纯解析的 kc-mtk-tests **不要**加这一行，它必须保持零外部依赖。
    kc_link_mtk_usb(kc-mtkproto-tests)
    if(MSVC)
        target_compile_options(kc-mtkproto-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-mtkproto-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME mtkproto-tests COMMAND kc-mtkproto-tests)

    # MTK 深度功能（GPT 备份 / 深度备份 / super 解包 / 固件包发现）单测：
    # 只依赖 QtCore + 已有纯逻辑层（sparse / payload / OFP / Digest），不碰设备。
    # 每个测试文件自带 main()，所以单列一个目标。
    add_executable(kc-mtkfeature-tests
        tests/MtkFeatureTest.cpp
        ${MTK_FEATURE_SOURCES}
        ${MTK_PARSER_SOURCES}
        storage/SparseImage.cpp
        storage/PayloadParser.cpp
        oplus/AesCfb.cpp
        oplus/OfpExtractor.cpp
        kc/security/Digest.cpp
    )
    target_include_directories(kc-mtkfeature-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-mtkfeature-tests PRIVATE Qt6::Core bcrypt z ${KC_COMPRESSION_LIBS})
    if(MSVC)
        target_compile_options(kc-mtkfeature-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-mtkfeature-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME mtkfeature-tests COMMAND kc-mtkfeature-tests)

    # ── 停更离线版（2.0.6）：RequestSigner / EnvGuard 等联网单测已随功能移除 ──

    # 日志采集单测（本地日志的纯逻辑层：落盘 / 采集裁剪 / 载荷结构）
    add_executable(kc-diag-tests
        tests/LogCollectorTest.cpp
        kc/diag/SessionLog.cpp
        kc/diag/LogCollector.cpp
        kc/config/AppStatePaths.cpp
    )
    target_include_directories(kc-diag-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-diag-tests PRIVATE Qt6::Core)
    if(MSVC)
        target_compile_options(kc-diag-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-diag-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME diag-tests COMMAND kc-diag-tests)

    # 刷机记录单测（2026-10-29）：JSONL 往返 / 坏行容忍 / CSV 导出 / 500 条上限 / 清空。
    # 单独一个 target：LogCollectorTest.cpp 自带 main()，不能并进 kc-diag-tests。
    add_executable(kc-flashhistory-tests
        tests/FlashHistoryTest.cpp
        kc/diag/FlashHistory.cpp
        kc/config/AppStatePaths.cpp
    )
    target_include_directories(kc-flashhistory-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-flashhistory-tests PRIVATE Qt6::Core)
    if(MSVC)
        target_compile_options(kc-flashhistory-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-flashhistory-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME flashhistory-tests COMMAND kc-flashhistory-tests)

    # 刷机前备份单测（2026-10-31）：白名单口径 / 大小上限 / 目录名清洗 / manifest 往返 / 清理策略
    add_executable(kc-preflash-backup-tests
        tests/PreFlashBackupTest.cpp
        kc/diag/PreFlashBackup.cpp
        kc/config/AppStatePaths.cpp
        kc/security/Sha256.cpp
    )
    target_include_directories(kc-preflash-backup-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-preflash-backup-tests PRIVATE Qt6::Core)
    if(WIN32)
        target_link_libraries(kc-preflash-backup-tests PRIVATE bcrypt)
    endif()
    if(MSVC)
        target_compile_options(kc-preflash-backup-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-preflash-backup-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME preflash-backup-tests COMMAND kc-preflash-backup-tests)

    # 主题包单测（2026-10-31）：JSON 往返 / 非法值拒绝 / 向前兼容 / 内置预设合法性
    add_executable(kc-theme-pack-tests
        tests/ThemePackTest.cpp
        kc/config/ThemePack.cpp
        kc/config/AppSettings.cpp
        kc/config/AppStatePaths.cpp
    )
    target_include_directories(kc-theme-pack-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-theme-pack-tests PRIVATE Qt6::Core)
    if(WIN32)
        target_link_libraries(kc-theme-pack-tests PRIVATE crypt32 bcrypt advapi32)
    endif()
    if(MSVC)
        target_compile_options(kc-theme-pack-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-theme-pack-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME theme-pack-tests COMMAND kc-theme-pack-tests)

    # 刷机辅助三模块单测（2026-10-31）
    add_executable(kc-assist-tools-tests
        tests/AssistToolsTest.cpp
        kc/tools/ImageProbe.cpp
        kc/tools/DeviceReport.cpp
        kc/tools/PreflightChecks.cpp
        kc/tools/TextTable.cpp
    )
    target_include_directories(kc-assist-tools-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-assist-tools-tests PRIVATE Qt6::Core)
    if(MSVC)
        target_compile_options(kc-assist-tools-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-assist-tools-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME assist-tools-tests COMMAND kc-assist-tools-tests)

    # 刷机计划预演单测（2026-10-31）：区间计算 / 重叠检测 / 保护分区 / 字节统计
    add_executable(kc-flash-dryrun-tests
        tests/FlashDryRunTest.cpp
        kc/tools/FlashDryRun.cpp
        storage/RawProgramParser.cpp
        storage/DynamicSuper.cpp
        storage/SparseImage.cpp
        storage/LunCapacity.cpp
        kc/tools/TextTable.cpp
        kc/security/Sha256.cpp
    )
    target_include_directories(kc-flash-dryrun-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-flash-dryrun-tests PRIVATE Qt6::Core Qt6::Xml)
    if(WIN32)
        target_link_libraries(kc-flash-dryrun-tests PRIVATE bcrypt)
    endif()
    if(MSVC)
        target_compile_options(kc-flash-dryrun-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-flash-dryrun-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME flash-dryrun-tests COMMAND kc-flash-dryrun-tests)

    # ZIP 打包单测（诊断包的底层）：CRC32 测试向量 / 手工解析回中央目录 / 确定性。
    add_executable(kc-zip-tests
        tests/ZipWriterTest.cpp
        kc/tools/ZipWriter.cpp
    )
    target_include_directories(kc-zip-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-zip-tests PRIVATE Qt6::Core)
    if(MSVC)
        target_compile_options(kc-zip-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-zip-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME zip-tests COMMAND kc-zip-tests)

    # ZIP 解压单测（平台工具包 tools.zip 的底层）：store / deflate 往返、
    # CRC 损坏拒绝、截断拒绝、路径安全（zip-slip）、按名解压。
    add_executable(kc-zipreader-tests
        tests/ZipReaderTest.cpp
        kc/tools/ZipReader.cpp
        kc/tools/ZipWriter.cpp
    )
    target_include_directories(kc-zipreader-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    # zlib：deflate 解压
    target_link_libraries(kc-zipreader-tests PRIVATE Qt6::Core z)
    if(MSVC)
        target_compile_options(kc-zipreader-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-zipreader-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME zipreader-tests COMMAND kc-zipreader-tests)

    # 分段并发下载手动验证工具（需要联网，不进 ctest 默认集合）：
    #   chunk-dl-test <url> <outPath> <parallel> [minChunkBytes]
    # 用来对比「单连接 vs 4/6 段并发」的实际吞吐，验证 Range 分段真的更快。
    add_executable(kc-chunkdl-tool
        tests/ChunkedDownloaderTest.cpp
        kc/net/ChunkedDownloader.cpp
    )
    target_include_directories(kc-chunkdl-tool PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-chunkdl-tool PRIVATE Qt6::Core Qt6::Network)

    # 表格导出单测（分区表 CSV / 等宽 TXT）：RFC4180 转义 / UTF-8 BOM / CJK 宽度。
    add_executable(kc-texttable-tests
        tests/TextTableTest.cpp
        kc/tools/TextTable.cpp
    )
    target_include_directories(kc-texttable-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-texttable-tests PRIVATE Qt6::Core)
    if(MSVC)
        target_compile_options(kc-texttable-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-texttable-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME texttable-tests COMMAND kc-texttable-tests)

    # 快捷指令单测（2026-10-29 新功能）：动作表口径 / 文本序列化往返（含分隔符与 % 转义）/
    # 校验 / 执行编排的「失败即中止」。这一层不碰设备，只依赖 QtCore。
    add_executable(kc-shortcut-tests
        tests/ShortcutModelTest.cpp
        kc/tools/ShortcutModel.cpp
    )
    target_include_directories(kc-shortcut-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-shortcut-tests PRIVATE Qt6::Core)
    if(MSVC)
        target_compile_options(kc-shortcut-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-shortcut-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME shortcut-tests COMMAND kc-shortcut-tests)

    # XML 自动绑定（2026-11-17）：label 大小写不敏感 + trim + 精确匹配 / META 免合并
    # super 永不绑定 / 目标行已绑定时先绑的先用 / 源文件缺失不绑定。
    add_executable(kc-autobind-tests
        tests/XmlAutoBindTest.cpp
        kc/tools/XmlAutoBind.cpp
    )
    target_include_directories(kc-autobind-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-autobind-tests PRIVATE Qt6::Core)
    if(MSVC)
        target_compile_options(kc-autobind-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-autobind-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME autobind-tests COMMAND kc-autobind-tests)

    # AppSettings 持久化（2026-11-17）：在一次性 temp LOCALAPPDATA 里跑，覆盖
    # 全新安装默认值 / save→load 往返 / v3→v4 合规迁移（PIPL：环境检测强制关）。
    add_executable(kc-settings-tests
        tests/AppSettingsTest.cpp
        kc/config/AppSettings.cpp
        kc/config/AppStatePaths.cpp
    )
    target_include_directories(kc-settings-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-settings-tests PRIVATE Qt6::Core)
    if(MSVC)
        target_compile_options(kc-settings-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-settings-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME settings-tests COMMAND kc-settings-tests)

    # MTK 页「多数据源合并」回归（2026-11-03）：scatter + 每个 GPT LUN 各一组
    # 合并进同一张表。钉住四条不变量：读新 LUN 不冲掉旧 LUN / 重读同一 LUN 不翻倍 /
    # 「来源」列按需出现且标签正确 / 来源筛选只显示该来源的行。
    # 用 makeProbeGpt 合成 GPT 字节 + injectGptForProbe 走真机同一条解析路径，
    # 无设备、无文件、无网络依赖。
    add_executable(kc-mtk-merge-ui-tests
        tests/MtkFlashPageMergeTest.cpp
        ${EDL_FULL_SOURCES}
        ${KC_CORE_SOURCES}
        ${UI_SOURCES}
        ${DIALOG_SOURCES}
        ${ROOT_SOURCES}
        ${RESOURCE_FILES}
    )
    target_include_directories(kc-mtk-merge-ui-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-mtk-merge-ui-tests PRIVATE
        Qt6::Core Qt6::Widgets Qt6::SerialPort Qt6::Xml Qt6::Network ${KC_COMPRESSION_LIBS} z)
    if(WIN32)
        target_link_libraries(kc-mtk-merge-ui-tests PRIVATE crypt32 bcrypt advapi32 iphlpapi wbemuuid ole32 oleaut32 setupapi cfgmgr32 mfplat mfreadwrite mfuuid winmm)
    endif()
    if(MSVC)
        target_compile_options(kc-mtk-merge-ui-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-mtk-merge-ui-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME mtk-merge-ui-tests COMMAND kc-mtk-merge-ui-tests)

    # 「云端引导」对话框装配回归（2026-11-17）：两张卡在位 / 云端目录兜底展示内置清单 /
    # 按下发条目铺行 / 空扫描空态 / VIP 三件套识别回填 / firehose 候选回填。
    # offscreen、无网络（不 show()，showEvent 才会拉目录）。
    add_executable(kc-cloudguide-ui-tests
        tests/CloudGuideDialogTest.cpp
        ${EDL_FULL_SOURCES}
        ${KC_CORE_SOURCES}
        ${UI_SOURCES}
        ${DIALOG_SOURCES}
        ${ROOT_SOURCES}
        ${RESOURCE_FILES}
    )
    target_include_directories(kc-cloudguide-ui-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-cloudguide-ui-tests PRIVATE
        Qt6::Core Qt6::Widgets Qt6::SerialPort Qt6::Xml Qt6::Network ${KC_COMPRESSION_LIBS} z)
    if(WIN32)
        target_link_libraries(kc-cloudguide-ui-tests PRIVATE crypt32 bcrypt advapi32 iphlpapi wbemuuid ole32 oleaut32 setupapi cfgmgr32 mfplat mfreadwrite mfuuid winmm)
    endif()
    if(MSVC)
        target_compile_options(kc-cloudguide-ui-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-cloudguide-ui-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME cloudguide-ui-tests COMMAND kc-cloudguide-ui-tests)

    # EDL 刷写页（新版）UI 结构与状态机回归（移植自旧 maintenance-ui-tests）：
    # 构造 / fail-closed、高级功能下拉、重启下拉、状态机反射、分区表填表、
    # LogView 操作行、刷机历史落盘、主题切换。无头、无设备、无网络。
    # 注意：「云端引导」对话框只在 showEvent 时才去拉 /api/v2/firmware/catalog，
    #       本测试不 show() —— 无网络也能跑。
    add_executable(kc-edl-flash-ui-tests
        tests/EdlFlashPageUiTest.cpp
        ${EDL_FULL_SOURCES}
        ${KC_CORE_SOURCES}
        ${UI_SOURCES}
        ${DIALOG_SOURCES}
        ${ROOT_SOURCES}
        ${RESOURCE_FILES}
    )
    target_include_directories(kc-edl-flash-ui-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-edl-flash-ui-tests PRIVATE
        Qt6::Core Qt6::Widgets Qt6::SerialPort Qt6::Xml Qt6::Network ${KC_COMPRESSION_LIBS} z)
    if(WIN32)
        target_link_libraries(kc-edl-flash-ui-tests PRIVATE crypt32 bcrypt advapi32 iphlpapi wbemuuid ole32 oleaut32 setupapi cfgmgr32 mfplat mfreadwrite mfuuid winmm)
    endif()
    if(MSVC)
        target_compile_options(kc-edl-flash-ui-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-edl-flash-ui-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME edl-flash-ui-tests COMMAND kc-edl-flash-ui-tests)

    # 趣味功能纯逻辑测试（2026-11-14）：FlashStats 聚合 / 成就判定。
    # 只链 Qt6::Core —— 不碰界面、不碰刷机，纯统计与规则。
    add_executable(kc-funfeatures-tests
        tests/FunFeaturesTest.cpp
        kc/diag/FlashStats.cpp
        kc/diag/Achievements.cpp
        kc/diag/FlashHistory.cpp
        kc/config/AppStatePaths.cpp
    )
    target_include_directories(kc-funfeatures-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-funfeatures-tests PRIVATE Qt6::Core bcrypt ${KC_COMPRESSION_LIBS})
    if(MSVC)
        target_compile_options(kc-funfeatures-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-funfeatures-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME funfeatures-tests COMMAND kc-funfeatures-tests)

    # 全站布局冒烟（2026-11 产品风重设计）：20 页 × 双主题 × 三种窗口尺寸，
    # 断言「每页有标题 / 无横向滚动 / 无控件被压扁 / 无控件超出窗口」。
    # 为什么必须进 CI：排版坏了程序不报错，只有人眼看截图才发现；截图进不了 CI。
    add_executable(kc-ui-layout-tests
        tests/UiLayoutSmokeTest.cpp
        ${EDL_FULL_SOURCES}
        ${KC_CORE_SOURCES}
        ${UI_SOURCES}
        ${DIALOG_SOURCES}
        ${ROOT_SOURCES}
        ${RESOURCE_FILES}
    )
    target_include_directories(kc-ui-layout-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-ui-layout-tests PRIVATE
        Qt6::Core Qt6::Widgets Qt6::SerialPort Qt6::Xml Qt6::Network ${KC_COMPRESSION_LIBS} z)
    if(WIN32)
        target_link_libraries(kc-ui-layout-tests PRIVATE crypt32 bcrypt advapi32 iphlpapi wbemuuid ole32 oleaut32 setupapi cfgmgr32 mfplat mfreadwrite mfuuid winmm)
    endif()
    if(MSVC)
        target_compile_options(kc-ui-layout-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-ui-layout-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME ui-layout-tests COMMAND kc-ui-layout-tests)

    # 订阅内核纯逻辑测试（2026-11）：Entitlement 解析/到期/宽限/时钟回拨/缓存，
    # SubscriptionGate 状态机与 notice，MembershipService 转发与 KC_SKIP_LICENSE。
    # 不编译 SubscriptionService（依赖网络/登录态），保证测试离线可跑。
    # 🔴 用 TARGET Qt6::Test 守卫：精简 Qt（发布用）没有 Test 组件，
    #    没有它时只是不建这个测试目标，不影响主程序与发布构建。
    if(TARGET Qt6::Test)
    add_executable(kc-subscription-tests
        tests/SubscriptionTests.cpp
        kc/billing/Entitlement.cpp
        kc/billing/SubscriptionGate.cpp
        kc/billing/SubscriptionService.cpp
        kc/auth/MembershipService.cpp
        kc/auth/AuthSession.cpp
        kc/net/ApiClient.cpp
        kc/net/ChunkedDownloader.cpp
        kc/security/Sha256.cpp
        kc/security/AesGcm.cpp
        kc/config/AppStatePaths.cpp
        kc/config/ClientConfig.cpp
    )
    target_include_directories(kc-subscription-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-subscription-tests PRIVATE Qt6::Core Qt6::Network Qt6::Test)
    if(WIN32)
        target_link_libraries(kc-subscription-tests PRIVATE bcrypt)
    endif()
    if(MSVC)
        target_compile_options(kc-subscription-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-subscription-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME subscription-tests COMMAND kc-subscription-tests)
    endif()

    # UI 页面测试不应被订阅闸门拦截（它们验证布局/状态机，不验证商业逻辑）。
    set_tests_properties(mtk-merge-ui-tests edl-flash-ui-tests ui-layout-tests
        PROPERTIES ENVIRONMENT "KC_SKIP_LICENSE=1")

    # 主题对比度回归（WCAG AA）：两套主题里「文字令牌 × 承载面」全部达标。
    # 只链 QtCore + QtGui + ThemeManager，不建 QApplication，秒级完成。
    # ThemeManager 现在会读 AppSettings（界面字体注入）→ 补链 AppSettings/AppStatePaths。
    add_executable(kc-theme-contrast-tests
        tests/ThemeContrastTest.cpp
        ui/theme/ThemeManager.cpp
        ui/theme/ThemeManager.h
        kc/config/AppSettings.cpp
        kc/config/AppStatePaths.cpp
    )
    target_include_directories(kc-theme-contrast-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-theme-contrast-tests PRIVATE Qt6::Core Qt6::Gui Qt6::Widgets)
    if(MSVC)
        target_compile_options(kc-theme-contrast-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-theme-contrast-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME theme-contrast-tests COMMAND kc-theme-contrast-tests)

    # 固件校验纯逻辑测试（移植自 TMFTool 的 MD5 / SHA-256 校验 + 生成校验文件）：
    # 摘要测试向量、流式跨块一致性、coreutils 校验文件格式（文本 / 二进制 / CRLF）。
    add_executable(kc-checksum-tests
        tests/ChecksumTest.cpp
        kc/security/Digest.cpp
        kc/tools/FirmwareChecksum.cpp
    )
    target_include_directories(kc-checksum-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-checksum-tests PRIVATE Qt6::Core bcrypt)
    if(MSVC)
        target_compile_options(kc-checksum-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-checksum-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME checksum-tests COMMAND kc-checksum-tests)

    # 更新包校验单测（2026-10-31）：SHA-256 完整性 + ECDSA 真实性。
    # 安全关键代码 —— 重点覆盖「拒绝路径」（fail-closed），放行不该放行的包才是事故。
    add_executable(kc-update-verifier-tests
        tests/UpdateVerifierTest.cpp
        kc/update/UpdateVerifier.cpp
        kc/security/Sha256.cpp
    )
    target_include_directories(kc-update-verifier-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-update-verifier-tests PRIVATE Qt6::Core)
    if(WIN32)
        target_link_libraries(kc-update-verifier-tests PRIVATE bcrypt)
    endif()
    if(MSVC)
        target_compile_options(kc-update-verifier-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-update-verifier-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME update-verifier-tests COMMAND kc-update-verifier-tests)

    # ── 停更离线版（2.0.6）：环境检测 / 上报协议测试（kc-env-tests）已随功能移除 ──

    # ── B 组逻辑层（2026-10-31）：恢复现场 / 批量队列 / 分区表对比 ────────────
    # 三个模块都只依赖 QtCore、不碰 UI 与设备，各自单列一个 target
    # （每个测试文件自带 main()，不能合并）。

    # 一键「恢复上次现场」：操作白名单 / 设备一致性 / 包存在性 / 分区摘要解析。
    # 需要 FlashHistory.h 的 FlashRecord 定义，但不链 FlashHistory.cpp
    # （只用结构体，不碰落盘）。
    add_executable(kc-flash-replay-tests
        tests/FlashReplayTest.cpp
        kc/tools/FlashReplay.cpp
    )
    target_include_directories(kc-flash-replay-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-flash-replay-tests PRIVATE Qt6::Core)
    if(MSVC)
        target_compile_options(kc-flash-replay-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-flash-replay-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME flash-replay-tests COMMAND kc-flash-replay-tests)

    # 批量刷机队列：状态迁移合法性 / 失败不阻塞后续 / 入队去重 / 汇总口径。
    add_executable(kc-flash-queue-tests
        tests/FlashQueueTest.cpp
        kc/tools/FlashQueue.cpp
    )
    target_include_directories(kc-flash-queue-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-flash-queue-tests PRIVATE Qt6::Core)
    if(MSVC)
        target_compile_options(kc-flash-queue-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-flash-queue-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME flash-queue-tests COMMAND kc-flash-queue-tests)

    # 分区表对比：增 / 删 / 改三张清单，改动要能区分起始扇区 / 大小 / LUN。
    # 复用 core/Types.h 的 PartitionInfo（与 GptParser 同一套结构，不另造一份）。
    add_executable(kc-gpt-diff-tests
        tests/GptDiffTest.cpp
        kc/tools/GptDiff.cpp
    )
    target_include_directories(kc-gpt-diff-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-gpt-diff-tests PRIVATE Qt6::Core)
    if(MSVC)
        target_compile_options(kc-gpt-diff-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-gpt-diff-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME gpt-diff-tests COMMAND kc-gpt-diff-tests)

    # 固件包完整性预检（A2，选包即校）：空文件 / 截断 / 缺校验文件 / 校验通过 /
    # 校验不匹配 / XML 声明 size 对不上。纯逻辑，只依赖 QtCore + CNG 摘要。
    add_executable(kc-firmware-precheck-tests
        tests/FirmwarePrecheckTest.cpp
        kc/tools/FirmwarePrecheck.cpp
        kc/tools/FirmwareChecksum.cpp
        kc/security/Digest.cpp
    )
    target_include_directories(kc-firmware-precheck-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-firmware-precheck-tests PRIVATE Qt6::Core bcrypt)
    if(MSVC)
        target_compile_options(kc-firmware-precheck-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-firmware-precheck-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME firmware-precheck-tests COMMAND kc-firmware-precheck-tests)

    # 小米线刷脚本单测（2026-12）：flash_all*.bat 动态发现 / 档位中文名，
    # 脚本清洗（机型校验 / 防回滚 / crclist / 失败中止 → 全部去掉，只留刷写命令），
    # set_active 切换槽位与 reboot 自动重启必须保留。
    add_executable(kc-xiaomi-script-tests
        tests/XiaomiFlashScriptTest.cpp
        kc/tools/XiaomiFlashScript.cpp
    )
    target_include_directories(kc-xiaomi-script-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-xiaomi-script-tests PRIVATE Qt6::Core)
    if(MSVC)
        target_compile_options(kc-xiaomi-script-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-xiaomi-script-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME xiaomi-script-tests COMMAND kc-xiaomi-script-tests)

    # ═════════════════════════════════════════════════════════════════════════
    #  安装器 payload / 命令行单测（2026-11-07）
    #
    #  被测代码是零 Qt 的（installer/ 下只有 Win32 + zstd），所以这里也**不链 Qt**
    #  —— 与「安装器必须能在没装 Qt 的机器上跑」保持同一个承诺。链的只有 zstd
    #  （容器压缩）和 shlwapi（CommandLineToArgvW）。
    #
    #  重点覆盖 zip-slip：`../evil`、`C:/evil`、`//server/share` 必须被拒绝，
    #  且要证明「一个文件都没写出去」（见 tests/InstallerTest.cpp 里的穷举表）。
    # ═════════════════════════════════════════════════════════════════════════
    add_executable(kc-installer-tests
        tests/InstallerTest.cpp
        installer/payload_embed.cpp
        installer/cmdline.cpp
        installer/win_text.cpp
    )
    target_include_directories(kc-installer-tests PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(kc-installer-tests PRIVATE zstd shlwapi)
    if(MSVC)
        target_compile_options(kc-installer-tests PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-installer-tests PRIVATE -Wall -Wextra -Wpedantic)
    endif()
    add_test(NAME installer-tests COMMAND kc-installer-tests)
endif()

# ═════════════════════════════════════════════════════════════════════════════
#  原生单文件安装器（2026-11-07）
#
#  用户明确拒绝 7z（任何形式），而本机 makensis.exe 会被杀软在写入时删掉 ⇒
#  NSIS 也不可用。所以安装器是**自己写的 Win32 程序 + 自己定的 zstd 容器**：
#
#    kc-installer-stub  ──(kc-installer-pack 追加 payload)──▶ KunClient-Setup-<ver>.exe
#
#  · stub：纯 Win32（无 Qt），完全静态链接 ⇒ 干净机器上双击即跑，不缺 DLL。
#  · payload：主程序 exe + resources/platform-tools（adb/fastboot 随包免下载）
#    + resources/scrcpy（投屏包随包免下载），zstd -19 压缩。
#  · 容器格式 / 命令行 / zip-slip 防护策略：见 installer/installer_main.cpp 文件头。
#
#  ⚠️ 这两个目标**不进**默认 ALL：payload 体积大，每次 ninja 都重打包会让
#     「改一行代码」变成等三分钟。打包是显式发版步骤：
#       ninja kc-installer-stub        # 编 stub（快）
#       bash installer/build-installer.sh --build    # 打最终安装包
#     只编 stub 不会触发 payload 打包，正是刻意的。
#
#  🔴 只在 WIN32 上定义：安装器全程 Win32 API（注册表 / IShellLink / 已知文件夹），
#     没有非 Windows 实现，也不该假装有。
# ═════════════════════════════════════════════════════════════════════════════
if(WIN32)
    # ── 安装器本体（stub）───────────────────────────────────────────────────
    #  资源文件由模板生成：windres 的 -D 传不了带引号的字符串（实测 binutils
    #  2.47 一律 syntax error），所以走 configure_file 在配置期展开版本号。
    #  ⚠️ 变量名必须与 installer.rc.in 里的 @占位符@ 完全一致
    #     （configure_file @ONLY 只替换 @VAR@，标准 ${VAR} 形式反而不动）。
    #  图标 `logo.ico` 是相对 resources/ 找的（见下面的 include 路径）。
    set(KC_SETUP_VERSION_NUM
        "${PROJECT_VERSION_MAJOR},${PROJECT_VERSION_MINOR},${PROJECT_VERSION_PATCH},0")
    set(KC_SETUP_VERSION_STR "${PROJECT_VERSION}")
    configure_file(
        "${CMAKE_CURRENT_SOURCE_DIR}/installer/installer.rc.in"
        "${CMAKE_CURRENT_BINARY_DIR}/installer-installer.rc"
        @ONLY)

    add_executable(kc-installer-stub WIN32
        installer/installer_main.cpp
        installer/cmdline.cpp
        installer/payload_embed.cpp
        installer/win_text.cpp
        "${CMAKE_CURRENT_BINARY_DIR}/installer-installer.rc"
    )
    target_include_directories(kc-installer-stub PRIVATE
        ${CMAKE_CURRENT_SOURCE_DIR}
        # resources/ 进 include 路径：.rc 里的 `101 ICON "logo.ico"` 是相对
        # **include 路径**找的，不加这条 windres 会报 "logo.ico not found"。
        ${CMAKE_CURRENT_SOURCE_DIR}/resources)
    target_compile_definitions(kc-installer-stub PRIVATE
        KC_SETUP_VERSION="${PROJECT_VERSION}"
        UNICODE _UNICODE)

    # 只链系统库 + zstd。**没有 Qt** —— 这是安装器能在干净机器上跑起来的前提，
    # 也请不要再往这里加任何第三方依赖。
    target_link_libraries(kc-installer-stub PRIVATE
        zstd
        shell32     # SHGetKnownFolderPath / SHBrowseForFolder / ShellExecute
        ole32       # CoCreateInstance / IShellLink 的 COM 运行时
        uuid        # CLSID_ShellLink / IID_IShellLinkW 等 GUID 常量（MinGW 需要）
        shlwapi     # CommandLineToArgvW / Path* 工具
        advapi32    # 注册表
        comctl32    # 进度条控件
        # msimg32：GradientFill。安装器头部的品牌渐变用它画 ——
        # 系统自带 DLL，不增加分发负担。
        msimg32
        user32 gdi32
    )

    # wWinMain 入口（宽字符命令行）。MinGW 需要 -municode；MSVC 靠 UNICODE 宏自动选。
    if(MSVC)
        target_compile_options(kc-installer-stub PRIVATE /W4 /permissive- /utf-8)
        target_link_options(kc-installer-stub PRIVATE /ENTRY:wWinMainCRTStartup)
    else()
        target_compile_options(kc-installer-stub PRIVATE -Wall -Wextra -Wpedantic)
        target_link_options(kc-installer-stub PRIVATE
            -municode
            # 🔴 完全静态：stub 里有 libstdc++/libgcc，动态版会在干净机器上要求
            #    libstdc++-6.dll（单文件承诺当场破功）。
            -static
            -static-libgcc
            -static-libstdc++)
    endif()

    set_target_properties(kc-installer-stub PROPERTIES
        OUTPUT_NAME "KunClient-Setup-stub"
        # 安装器不参与主程序的 DLL 闭包/UPX 流程，产物单独放。
        RUNTIME_OUTPUT_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}/installer"
    )

    # ── 打包工具（构建期，不随产品分发）─────────────────────────────────────
    add_executable(kc-installer-pack
        installer/installer_pack.cpp
        installer/payload_embed.cpp
        installer/win_text.cpp
    )
    target_include_directories(kc-installer-pack PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_compile_definitions(kc-installer-pack PRIVATE UNICODE _UNICODE)
    target_link_libraries(kc-installer-pack PRIVATE zstd shlwapi shell32)
    if(MSVC)
        target_compile_options(kc-installer-pack PRIVATE /W4 /permissive- /utf-8)
    else()
        target_compile_options(kc-installer-pack PRIVATE -Wall -Wextra -Wpedantic)
        target_link_options(kc-installer-pack PRIVATE -static -static-libgcc -static-libstdc++)
    endif()
    set_target_properties(kc-installer-pack PROPERTIES
        RUNTIME_OUTPUT_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}/installer"
    )

    # ── 一键产出最终安装包（显式目标，不进 ALL）─────────────────────────────
    #  ninja kc-installer-package
    #    1. 先编 stub 与 pack 工具；
    #    2. 跑 pack：主程序 + platform-tools + scrcpy 打进 stub 末尾；
    #    3. 产出到 dist-static/KunClient-Setup-<ver>.exe（与主程序发版目录一致）。
    #
    #  ⚠️ 主程序路径必须在 add_custom_target **之前**定好：CMake 在配置期就把
    #     $ 变量展开进命令行了，写在后面对这里就是一个空串。
    #  优先级：显式 -DKC_INSTALLER_PAYLOAD_EXE=... > dist-static 带版本号的 >
    #          dist-static 不带版本号的 > 本构建目录里的 KunClient.exe。
    #  注意 dist-static 是 build-release.sh 的产物，不在 CMake 的依赖图里，
    #  所以「配置期找不到」不等于「构建期找不到」—— 真正缺失时 pack 工具会以
    #  「找不到主程序」明确失败，不会静默产出半截包。
    set(KC_INSTALLER_DIST "${CMAKE_CURRENT_SOURCE_DIR}/dist-static")
    set(KC_INSTALLER_OUTPUT "${KC_INSTALLER_DIST}/KunClient-Setup-${PROJECT_VERSION}.exe")
    # adb/fastboot 与 scrcpy 随包：用户反馈「安装包都已经是安装包了，直接打包 adb
    # 等必要文件在一起」——首启不再从云端下载，离线机器也能直接用 ADB / 投屏。
    set(KC_INSTALLER_PLATFORM_TOOLS "${CMAKE_CURRENT_SOURCE_DIR}/resources/platform-tools")
    set(KC_INSTALLER_SCRCPY "${CMAKE_CURRENT_SOURCE_DIR}/resources/scrcpy")

    if(NOT DEFINED KC_INSTALLER_PAYLOAD_EXE)
        if(EXISTS "${KC_INSTALLER_DIST}/KunClient-${PROJECT_VERSION}.exe")
            set(KC_INSTALLER_PAYLOAD_EXE "${KC_INSTALLER_DIST}/KunClient-${PROJECT_VERSION}.exe")
        elseif(EXISTS "${KC_INSTALLER_DIST}/KunClient.exe")
            set(KC_INSTALLER_PAYLOAD_EXE "${KC_INSTALLER_DIST}/KunClient.exe")
        else()
            # 生成器表达式：构建期才解析成真实路径，且会让 Ninja 知道要先编 KunClient。
            set(KC_INSTALLER_PAYLOAD_EXE "$<TARGET_FILE:KunClient>")
        endif()
    endif()
    message(STATUS "安装器 payload 主程序：${KC_INSTALLER_PAYLOAD_EXE}")

    add_custom_target(kc-installer-package
        COMMAND ${CMAKE_COMMAND} -E make_directory "${KC_INSTALLER_DIST}"
        COMMAND kc-installer-pack
                --stub $<TARGET_FILE:kc-installer-stub>
                --output "${KC_INSTALLER_OUTPUT}"
                --exe "${KC_INSTALLER_PAYLOAD_EXE}"
                --dir "platform-tools=${KC_INSTALLER_PLATFORM_TOOLS}"
                --dir "scrcpy=${KC_INSTALLER_SCRCPY}"
        DEPENDS kc-installer-stub kc-installer-pack
        COMMENT "打包 KunClient-Setup-${PROJECT_VERSION}.exe（主程序 + platform-tools + scrcpy）"
        VERBATIM)
endif()

# ── KunClient-Bridge：WinUI 3 用的 DLL（无 GUI，纯 C-ABI）──────────────
# 复用与主程序相同的源文件（KC_CORE_SOURCES + EDL_FULL_SOURCES），
# 编出纯 C-ABI 共享库；WinUI 3 通过 P/Invoke 调用，不重写 Qt 加密路径。
# 注意：不用 qt_add_library，因为静 Qt 模式下会被当静态 plugin 处理。
add_library(KunClientBridge SHARED
    cli/Bridge.cpp
    ${KC_CORE_SOURCES}
    ${EDL_FULL_SOURCES})
target_include_directories(KunClientBridge PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
target_link_libraries(KunClientBridge PRIVATE
    Qt6::Core
    Qt6::Network
    Qt6::SerialPort
    Qt6::Xml
    ${KC_COMPRESSION_LIBS}
    z
    crypt32 bcrypt advapi32 iphlpapi wbemuuid ole32 oleaut32 setupapi cfgmgr32 winmm ws2_32)

if(NOT QT6_IS_SHARED_LIBS_BUILD)
    set(KC_BRIDGE_PLUGINS Qt6::QWindowsIntegrationPlugin)
    if(TARGET Qt6::QModernWindowsStylePlugin)
        list(APPEND KC_BRIDGE_PLUGINS Qt6::QModernWindowsStylePlugin)
    endif()
    if(TARGET Qt6::QSchannelBackendPlugin)
        list(APPEND KC_BRIDGE_PLUGINS Qt6::QSchannelBackendPlugin)
    elseif(TARGET Qt6::QTlsBackendOpenSSLPlugin)
        list(APPEND KC_BRIDGE_PLUGINS Qt6::QTlsBackendOpenSSLPlugin)
    else()
        message(WARNING "KunClient-Bridge：找不到 TLS 后端插件，HTTPS 将不可用")
    endif()
    qt_import_plugins(KunClientBridge
        NO_DEFAULT
        INCLUDE ${KC_BRIDGE_PLUGINS})
endif()

set_target_properties(KunClientBridge PROPERTIES
    OUTPUT_NAME "KunClientBridge"
    POSITION_INDEPENDENT_CODE ON)

if(MINGW)
    target_link_options(KunClientBridge PRIVATE
        -Wl,--gc-sections
        -static -static-libgcc -static-libstdc++)
endif()

