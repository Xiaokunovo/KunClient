#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  kc::root —— Y700 一键免解 Root（移植自 Y700Remote cold v3.2.3）公共类型
//
//  三代机型（对应原工具 modelId）：
//    · y700_4  四代 TB322FC —— 现场动态 Root：读 boot/init_boot/vbmeta/abl，
//               打内核或 ramdisk 补丁，AVB 重签，按槽位写回；
//    · y700_5  五代 TB323FU —— LKM：读 init_boot 补 ramdisk，写 efisp + init_boot；
//    · y700_5g 无极 TB324ZC —— 写 abl + efisp + init_boot。
//
//  三代共用「读 → 生成 → 确认 → 写 → 逐项完整回读 SHA256 → 重启 → 装管理器」骨架，
//  具体生成/写入集合由各代 flow 实现（见 RootFlow.h）。
// ─────────────────────────────────────────────────────────────────────────────

#include <QByteArray>
#include <QHash>
#include <QMetaType>
#include <QString>
#include <QStringList>
#include <QVector>

#include <atomic>
#include <functional>

namespace kc::root {

enum class Y700Model {
    Unknown,
    // 一代/二代/三代：原工具只做机型识别，**没有** Root 资源与流程；
    // 为了和原工具 Root 页下拉一致（列出来但按钮禁用 + 资源状态提示）保留这三项。
    Gen1,     ///< Y700 一代 TB9707（modelId "y700_1"）
    Gen2,     ///< Y700 二代 TB320（modelId "y700_2"）
    Gen3,     ///< Y700 三代 TB321（modelId "y700_3"）
    Fourth,   ///< 四代 TB322FC（modelId "y700_4"）
    Gen5,     ///< 五代 TB323FU（modelId "y700_5"）
    Wuji,     ///< 无极 TB324ZC（modelId "y700_5g"）
};

/// 机型显示名（"Y700 四代 · TB322FC" 等）。
QString modelDisplayName(Y700Model model);
/// 原工具的 modelId（"y700_4" / "y700_5" / "y700_5g"）。
QString modelKey(Y700Model model);
/// 从 modelId 反解。
Y700Model modelFromKey(const QString& key);

/// 该机型是否有已核验的免解 Root 资源（等价原工具 Bd.Available）。
/// 一代/二代/三代返回 false —— 原工具也只在机型表里列出它们，Root 入口会拒绝。
bool modelRootAvailable(Y700Model model);

/// 资源状态文案（原工具 Bd.ResourceStatus 的原文，UI/拒绝提示用）。
QString modelResourceStatus(Y700Model model);

enum class RootAction {
    Root,             ///< 一键免解 Root（写 Root 镜像并装管理器）
    RestoreOriginal,  ///< 一键恢复原版（写回配套原厂 boot/init_boot/vbmeta，不装管理器）
    InstallManager,   ///< 单独安装管理器（设备已开机、ADB 在线；不进 9008、不写分区）
};

enum class RootManagerKind {
    None,
    KernelSU,   ///< me.weishu.kernelsu（ksuinit / kernelsu.ko / ksu.apk）
    SukiSU,     ///< com.sukisu.ultra（sukiinit / kernelsu.ko / suki.apk）
    APatch,     ///< me.bmax.apatch（仅四代：kptools 内核补丁 / apatch.apk）
};

/// 写入槽位（原工具 Bp："a" / "b" / "ab"）。
enum class SlotTarget {
    A,
    B,
    Both,
};

QString slotKey(SlotTarget slot);          ///< "a" / "b" / "ab"
SlotTarget slotFromKey(const QString& key);
/// 槽位显示名（"A" / "B" / "A+B"）。
QString slotDisplayName(SlotTarget slot);

/// 管理器 profile（对应原工具 aW 的核心字段 + 资源解析后的绝对路径）。
struct RootManagerProfile {
    RootManagerKind kind = RootManagerKind::None;
    QString id;            ///< 例如 "dynamic_ksu" / "dynamic_suki" / ...
    QString label;         ///< 界面显示，例如 "KernelSU 3.3.1 · LKM"
    QString packageName;   ///< me.weishu.kernelsu / com.sukisu.ultra / me.bmax.apatch
    QString mode;          ///< "LKM" / "APatch"
    QString versionName;
    int versionCode = 0;

    // 以下为解析后的绝对路径（由 Y700Resources 按机型/管理器填好，缺失为空）。
    QString initLoaderPath;  ///< ksuinit / sukiinit（LKM 用）
    QString modulePath;      ///< kernelsu.ko / 机型专用 ko
    QString apkPath;         ///< 管理器 APK
    QString kpimgPath;       ///< APatch 内核补丁镜像（仅四代 APatch）
    QString kptoolsPath;     ///< kptools.exe（仅四代 APatch）
};

/// 一次 Root 请求（UI → worker）。
struct RootRequest {
    Y700Model model = Y700Model::Unknown;
    RootAction action = RootAction::Root;
    RootManagerKind manager = RootManagerKind::None;
    // 🔴 不能叫 `slots`：Qt 把 slots 定义成了宏（QObject 的 slots 关键字），
    //    字段名会被宏展开掉，直接编译不过（expected unqualified-id before '='）。
    SlotTarget slotTarget = SlotTarget::A;
    /// 资源根目录（空 = Y700Resources::defaultRoot()）。
    QString resourceRoot;
    /// 9008 串口（"COM3"）。
    QString portName;
    /// 四代「恢复原版」时用户选的原厂完整解压包目录（可空）。
    QString firmwareDir;
    /// 会话工作目录覆盖（空 = <盘符根>\Y700FlashWork\<时间戳>_<机型>_root_<guid8>）。
    QString stageOverride;
    /// 原工具 UI 的「优先 Root 重启」选项（Bj 的 preferRoot）。
    bool preferRoot = true;
};

/// 三代共用的回调（跨线程由 UI 侧包装；log/status/progress 内部已切 UI 线程）。
struct RootCallbacks {
    std::function<void(const QString&)> log;        ///< 逐行日志
    std::function<void(const QString&)> status;     ///< 阶段文案（UI phase）
    std::function<void(int)> progress;              ///< 0–100
    /// 关键确认（进 9008 / 写入前 / 卸载重装管理器）；返回 false 表示用户取消。
    std::function<bool(const QString&)> confirm;
    /// 进入「等待 Android 启动」前的一次性提示（可空）。
    std::function<void(const QString&)> androidWait;
};

/// 执行结果（对应原工具 Bj 的公共字段，UI「最近操作结果」卡片用）。
struct RootResult {
    bool success = false;
    Y700Model model = Y700Model::Unknown;
    QString managerLabel;
    QString systemName;          ///< 识别到的系统（例如 "ZUXOS 1.5.10.259"），可空
    QString currentSlot;         ///< "a" / "b"
    QString writtenSlots;        ///< 实际写入的槽位显示名，例如 "A+B"

    bool writesStarted = false;
    bool imagesWritten = false;
    bool imagesVerified = false;
    bool systemRequested = false;      ///< 已请求重启进入系统
    bool androidBootConfirmed = false; ///< 已确认 Android 启动完成
    bool managerInstalled = false;
    QString installedManagerSerial;

    QString stageDir;
    QString error;
    QHash<QString, QString> writtenHashes;  ///< 分区名 → 写入数据 SHA256
};

} // namespace kc::root

// Qt 元类型注册（worker 线程 → UI 线程的信号参数需要）。
Q_DECLARE_METATYPE(kc::root::Y700Model)
Q_DECLARE_METATYPE(kc::root::RootAction)
Q_DECLARE_METATYPE(kc::root::RootManagerKind)
Q_DECLARE_METATYPE(kc::root::SlotTarget)
Q_DECLARE_METATYPE(kc::root::RootManagerProfile)
Q_DECLARE_METATYPE(kc::root::RootRequest)
Q_DECLARE_METATYPE(kc::root::RootResult)
