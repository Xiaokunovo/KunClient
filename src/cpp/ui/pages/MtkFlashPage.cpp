#include "ui/pages/MtkFlashPage.h"

#include "kc/auth/MembershipService.h"
#include "kc/mtk/MtkDevice.h"
#include "kc/mtk/MtkGpt.h"
#include "kc/mtk/MtkSuperUnpacker.h"
#include "kc/mtk/MtkWorker.h"
#include "kc/mtk/ScatterParser.h"
#include "storage/GptParser.h"
#include "storage/SparseImage.h"
#include "kc/diag/FlashHistory.h"
#include "ui/ShellStatus.h"
#include "ui/dialogs/ThemedMessageBox.h"
#include "ui/theme/ThemeManager.h"
#include "ui/widgets/ConfettiOverlay.h"
#include "ui/widgets/LogView.h"
#include "ui/widgets/NotificationBar.h"
#include "ui/widgets/TableEmptyHint.h"
#include "ui/widgets/UiKit.h"

#include <QCheckBox>
#include <QColor>
#include <QComboBox>
#include <QDateTime>
#include <QEvent>
#include <QFile>
#include <QFontDatabase>
#include <QFontMetrics>
#include <QResizeEvent>
#include <QSettings>
#include <QSignalBlocker>
#include <QStandardPaths>
#include <QDir>
#include <QFileDialog>
#include <QFileInfo>
#include <QFrame>
#include <QGridLayout>
#include <QHBoxLayout>
#include <QHeaderView>
#include <QInputDialog>
#include <QLabel>
#include <QLineEdit>
#include <QPointer>
#include <QProgressBar>
#include <QPushButton>
#include <QScrollArea>
#include <QSplitter>
#include <QStandardItemModel>
#include <QStringList>
#include <QTableWidget>
#include <QThread>
#include <QThreadPool>
#include <QTimer>
#include <QVBoxLayout>

#include <algorithm>
#include <cstring>
#include <functional>

namespace kc::ui {
namespace {

constexpr int kColCheck = 0;
constexpr int kColName = 1;
constexpr int kColAddr = 2;
constexpr int kColSize = 3;
constexpr int kColFile = 4;
constexpr int kColStatus = 5;
/// 「来源」列只在多数据源合并时才显示（单 LUN 时不占地方）。
constexpr int kColSource = 6;

/// 数据源键：scatter 一个，每个 GPT LUN 一个。
QString gptSourceKey(quint32 lun)
{
    return QStringLiteral("gpt:%1").arg(lun);
}

/// 各存储类型能挂几个 LUN（决定「读全部 LUN」要读几个、LUN 下拉给几项）。
/// eMMC 规范最多 8 个（BOOT1/2 + RPMB + USER + GP1..4）；
/// UFS 常见 6 个 LU（LU0..LU5），再多也多不到 8。
int lunCountFor(kc::mtk::StorageType storage)
{
    switch (storage) {
    case kc::mtk::StorageType::Ufs:  return 6;
    case kc::mtk::StorageType::Emmc: return 8;
    case kc::mtk::StorageType::Sdmmc: return 1;
    default: return 1;
    }
}

/// 把一段函数体丢进全局线程池（等价 C# 的 Task.Run）。
class LambdaTask : public QRunnable {
public:
    explicit LambdaTask(std::function<void()> fn) : m_fn(std::move(fn)) { setAutoDelete(true); }
    void run() override { m_fn(); }

private:
    std::function<void()> m_fn;
};

void runPooled(std::function<void()> fn)
{
    QThreadPool::globalInstance()->start(new LambdaTask(std::move(fn)));
}

/// 保护分区判定（scatter 口径）：名单命中，或 region/operation_type 里带 PROTECTED / BINREGION。
bool isProtectedPartition(const kc::mtk::ScatterInfo& info, const kc::mtk::ScatterPartition& part)
{
    if (info.protectedParts.contains(part.name, Qt::CaseInsensitive)) return true;
    const QString upperRegion = part.region.toUpper();
    const QString upperOp = part.operationType.toUpper();
    return upperRegion.contains(QStringLiteral("PROTECTED"))
        || upperOp.contains(QStringLiteral("PROTECTED"))
        || upperOp.contains(QStringLiteral("BINREGION"));
}

/// GPT 里的关键分区名（写坏就开不了机 / 丢 IMEI / 丢校准数据）。
/// MTK 包不一定带 operation_type 标记，读出来的 GPT 只能按名字兜底。
///
/// 🔴 这里**只放「丢了不可恢复」的那一类**。boot / recovery / vbmeta / system /
///    super 都是刷机的正常目标，把它们标成「保护分区」会让每次刷机都弹确认框 ——
///    用户很快就学会无脑点「是」，真正的保护提示反而失效。
bool isCriticalPartitionName(const QString& name)
{
    static const QStringList kCritical = {
        QStringLiteral("preloader"), QStringLiteral("proinfo"), QStringLiteral("nvram"),
        QStringLiteral("nvdata"), QStringLiteral("nvcfg"), QStringLiteral("protect1"),
        QStringLiteral("protect2"), QStringLiteral("seccfg"), QStringLiteral("persist"),
        QStringLiteral("efuse"), QStringLiteral("otp"), QStringLiteral("expdb"),
    };
    return kCritical.contains(name.trimmed(), Qt::CaseInsensitive);
}

} // namespace

QByteArray makeProbeGpt(quint32 lun)
{
    // 一个最小但**真实**的 GPT：LBA1 放头，LBA2..N 放分区项表。
    // 每 LUN 给不同的分区名，这样多 LUN 合并时一眼能看出哪行来自哪个 LUN。
    constexpr quint32 kSector = 512;
    constexpr quint32 kEntryCount = 128;
    constexpr quint32 kEntrySize = 128;
    constexpr quint64 kFirstUsableLba = 34;
    constexpr quint64 kEntryLba = 2;

    QByteArray data;
    data.fill('\0', static_cast<int>(kSector * 40));

    auto putU32 = [&data](qsizetype offset, quint32 value) {
        qToLittleEndian<quint32>(value, data.data() + offset);
    };
    auto putU64 = [&data](qsizetype offset, quint64 value) {
        qToLittleEndian<quint64>(value, data.data() + offset);
    };

    // ── LBA1：GPT 头（偏移 512）─────────────────────────────────────────
    const qsizetype h = kSector;
    std::memcpy(data.data() + h, "EFI PART", 8);
    putU32(h + 8, 0x00010000u);                  // revision
    putU32(h + 12, 92);                          // header size
    putU64(h + 24, 1);                           // current LBA
    putU64(h + 32, 39);                          // backup LBA
    putU64(h + 40, kFirstUsableLba);             // first usable
    putU64(h + 48, 39);                          // last usable
    putU64(h + 72, kEntryLba);                   // partition entry LBA
    putU32(h + 80, kEntryCount);                 // entry count
    putU32(h + 84, kEntrySize);                  // entry size

    // ── 分区项表（从 LBA2 起）───────────────────────────────────────────
    // 每 LUN 三个分区，名字带 LUN 前缀，方便肉眼与断言区分来源。
    struct Spec { const char* name; quint64 firstLba; quint64 lastLba; };
    QVector<Spec> specs;
    switch (lun) {
    case 0:
        specs = { { "userdata", 2048, 411647 }, { "metadata", 411648, 415743 },
                  { "super", 415744, 2664447 } };
        break;
    case 1:
        specs = { { "boot_a", 2048, 14335 }, { "boot_b", 14336, 26623 },
                  { "vbmeta_a", 26624, 30719 } };
        break;
    case 2:
        specs = { { "dtbo_a", 2048, 10239 }, { "dtbo_b", 10240, 18431 },
                  { "persist", 18432, 102399 } };
        break;
    default:
        specs = { { "misc", 2048, 4095 }, { "frp", 4096, 6143 },
                  { "nvdata", 6144, 65535 } };
        break;
    }

    for (int i = 0; i < specs.size(); ++i) {
        const qsizetype e = static_cast<qsizetype>(kEntryLba * kSector)
                          + static_cast<qsizetype>(i * kEntrySize);
        // type GUID 非零 = 有效分区项（GptParser 用它判断这一项是否为空）
        data[e + 0] = char(0xA2);
        data[e + 1] = char(0xA0);
        data[e + 2] = char(0xD0);
        data[e + 3] = char(0xEB);
        putU64(e + 32, specs.at(i).firstLba);
        putU64(e + 40, specs.at(i).lastLba);
        // 名字是 UTF-16LE，位于条目内偏移 56
        const QString name = QString::fromLatin1(specs.at(i).name);
        for (int c = 0; c < name.size() && c < 36; ++c) {
            qToLittleEndian<quint16>(name.at(c).unicode(), data.data() + e + 56 + c * 2);
        }
    }
    return data;
}

MtkFlashPage::MtkFlashPage(QWidget* parent)
    : BasePage(parent)
{
    setTitle(QStringLiteral("MTK"));
    buildUi();
}

MtkFlashPage::~MtkFlashPage()
{
    stopWorker();
}

void MtkFlashPage::onActivated()
{
    // 轻量扫描：只刷新设备读数，不握手（握手要点按钮，避免切页就占口）。
    scanDevicesOnly();
    updateActionButtons();
}

// ─────────────────────────────────────────────────────────────────────────────
//  UI 构建
// ─────────────────────────────────────────────────────────────────────────────
void MtkFlashPage::buildUi()
{
    // 2026-11 产品风重排：
    //   旧版顶部自己画了一条 38px 的「MediaTek · BROM 刷写」快捷条 —— 当时外壳
    //   统一给每页挂了页头，页内再画一条等于同一页有两个标题，删掉。
    //   2.3.6 页头又按用户反馈整体删除：现在面包屑（刷机 / MTK）就是页面身份，
    //   页内快捷条同样不复生（顶栏已够用）；主操作「写入」归位回左卡动作行。
    //   分栏仍是「左配置+分区表 / 右日志+设备信息+进度」，但两栏的最小宽按内容
    //   重算：左栏 ~420 起、右栏 ~330 起，合计 762 < 1152 窗口内容区的 856，
    //   下拉/读数/按钮再也不会把分区表挤到出横向滚动条（旧版左卡 body 最小宽
    //   923，1152 下必出横向条）。
    auto* layout = new QVBoxLayout(this);
    layout->setContentsMargins(12, 8, 12, 8);
    layout->setSpacing(0);

    m_notify = new NotificationBar(this);
    m_notify->hide();
    registerNotifyBar(m_notify);

    auto* splitter = new QSplitter(Qt::Horizontal, this);
    splitter->setChildrenCollapsible(false);
    splitter->setHandleWidth(12);
    auto* left = buildLeftCard();
    left->setMinimumWidth(400);
    left->setMaximumWidth(560);
    splitter->addWidget(left);
    auto* right = buildRightCard();
    right->setMinimumWidth(330);
    splitter->addWidget(right);
    splitter->setStretchFactor(0, 3);
    splitter->setStretchFactor(1, 2);
    // 1152 宽下内容区 856：424 + 420 + 12 分隔 = 856，刚好铺满。
    // 右卡最小宽实测 ~406（日志抬头 + 设备信息 + 进度的合计），给到 420 留余量；
    // 更宽时左栏多吃（表格是主内容），右栏保持日志可读宽度。
    splitter->setSizes({424, 420});

    layout->addWidget(splitter, 1);

    applyHeaderLayout();
    updateCheckSummary();
    resetProgress();
    updateActionButtons();
}

QWidget* MtkFlashPage::buildLeftCard()
{
    auto* card = new QFrame(this);
    card->setObjectName(QStringLiteral("card"));
    auto* layout = new QVBoxLayout(card);
    layout->setContentsMargins(0, 0, 0, 10);
    layout->setSpacing(0);

    // ── 页签条：标题 + 存储 + LUN + 读分区表（对齐 EDL 的 cardTabs 行）──
    auto* tabs = new QFrame(card);
    tabs->setObjectName(QStringLiteral("cardTabs"));
    tabs->setFixedHeight(40);
    auto* tabLayout = new QHBoxLayout(tabs);
    tabLayout->setContentsMargins(17, 0, 12, 0);
    tabLayout->setSpacing(8);

    auto* flashTab = new QPushButton(QStringLiteral("MTK 刷写"), tabs);
    flashTab->setObjectName(QStringLiteral("cardTab"));
    flashTab->setProperty("active", true);
    flashTab->setFixedHeight(40);
    flashTab->setCursor(Qt::ArrowCursor);
    flashTab->setFocusPolicy(Qt::NoFocus);
    tabLayout->addWidget(flashTab);
    tabLayout->addStretch();

    // 🔴 2026-11-04：页签条右侧改成 EDL 那套「LUN 下拉 + 高级功能 ▾ 下拉」。
    //    MTK 原来这里是「存储 + LUN + 读分区表」三个控件并排，右边比 EDL 多挤了
    //    一个按钮，两页的页签条一眼就不像同一个组件。现在把「读分区表 / 读全部
    //    LUN」这两项收进下拉（与 EDL 把维护动作收进「高级功能」是同一个口径），
    //    页签条右边只剩 LUN + 高级功能，宽度和 EDL 对齐。
    auto* lunKey = new QLabel(QStringLiteral("LUN"), tabs);
    lunKey->setObjectName(QStringLiteral("statusLabel"));
    m_lunCombo = new QComboBox(tabs);
    m_lunCombo->setObjectName(QStringLiteral("lunCombo"));
    for (int index = 0; index < 8; ++index) {
        m_lunCombo->addItem(QStringLiteral("LUN %1").arg(index), index);
    }
    m_lunCombo->setFixedWidth(84);
    m_lunCombo->setToolTip(QStringLiteral(
        "eMMC：0=USER / 1=BOOT1 / 2=BOOT2 / 3=RPMB / 4..7=GP1..GP4；"
        "UFS：0=USER / 1=BOOT1 / 2=BOOT2 / 3=RPMB"));
    connect(m_lunCombo, QOverload<int>::of(&QComboBox::currentIndexChanged), this,
            [this](int index) { m_currentLun = static_cast<quint32>(qMax(0, index)); });
    tabLayout->addWidget(lunKey);
    tabLayout->addWidget(m_lunCombo);

    // 存储类型下拉在下面的「设备读数行」里创建（对齐 EDL 的串口行）。
    m_advancedCombo = new QComboBox(tabs);
    m_advancedCombo->setObjectName(QStringLiteral("advancedCombo"));
    m_advancedCombo->setToolTip(
        QStringLiteral("读表与维护：读分区表 / 读全部 LUN / 切换存储类型 / 引导 DA"));
    m_advancedCombo->setMaxVisibleItems(16);
    // 与 EDL 同款：收起态只占「高级功能 ▾」几个字，弹出层按条目内容自己撑开。
    m_advancedCombo->setSizeAdjustPolicy(QComboBox::AdjustToMinimumContentsLengthWithIcon);
    m_advancedCombo->setMinimumContentsLength(8);
    m_advancedCombo->addItem(QStringLiteral("高级功能 ▾"));
    {
        const auto addHeader = [this](const QString& text) { m_advancedCombo->addItem(text); };
        const auto addAction = [this](const QString& text, const QString& id,
                                      const QString& tip) {
            m_advancedCombo->addItem(text, id);
            m_advancedCombo->setItemData(m_advancedCombo->count() - 1, tip, Qt::ToolTipRole);
        };
        addHeader(QStringLiteral("── 读分区表 ──"));
        addAction(QStringLiteral("读分区表（当前 LUN）"), QStringLiteral("readGpt"),
                  QStringLiteral("从设备按所选 LUN 读 GPT，并合并进当前表（不同 LUN 互不覆盖）"));
        addAction(QStringLiteral("读全部 LUN"), QStringLiteral("readAllLuns"),
                  QStringLiteral("依次读取该存储类型下所有 LUN 的分区表（UFS 6 个 / eMMC 8 个），"
                                 "合并成一张表；读不到的 LUN 自动跳过"));
        addHeader(QStringLiteral("── 存储与 DA ──"));
        addAction(QStringLiteral("存储类型：UFS"), QStringLiteral("storageUfs"),
                  QStringLiteral("按 UFS 读取（通常 6 个 LUN）"));
        addAction(QStringLiteral("存储类型：eMMC"), QStringLiteral("storageEmmc"),
                  QStringLiteral("按 eMMC 读取（通常 8 个 LUN）"));
        addAction(QStringLiteral("引导 DA"), QStringLiteral("bootDa"),
                   QStringLiteral("用当前 DA 文件引导（连接设备后可随时重试）"));
        addHeader(QStringLiteral("── GPT 工具 ──"));
        addAction(QStringLiteral("备份 GPT（PGPT + SGPT）"), QStringLiteral("gptBackup"),
                   QStringLiteral("保存当前 LUN 的主 GPT，并按磁盘容量重建备份 GPT（gpt.json 带 SHA256）"));
        addAction(QStringLiteral("校验 GPT 备份"), QStringLiteral("gptVerify"),
                   QStringLiteral("校验备份目录里的 pgpt.bin / sgpt.bin / gpt.json"));
        addAction(QStringLiteral("恢复 GPT 备份"), QStringLiteral("gptRestore"),
                   QStringLiteral("把备份目录里的主 / 备 GPT 写回设备用户区（危险）"));
        addAction(QStringLiteral("由 scatter 重建 GPT"), QStringLiteral("gptRebuild"),
                   QStringLiteral("按 scatter 的分区布局生成完整 GPT 并写回设备（危险）"));
        addHeader(QStringLiteral("── 深度刷机 ──"));
        addAction(QStringLiteral("载入固件包"), QStringLiteral("openFirmware"),
                   QStringLiteral("解析 ZIP / OFP / payload / scatter 固件包并填入分区表"));
        addAction(QStringLiteral("深度备份（勾选分区）"), QStringLiteral("deepBackup"),
                   QStringLiteral("读回勾选分区到目录，并生成带 SHA256 的 manifest.json"));
        addAction(QStringLiteral("从备份恢复"), QStringLiteral("deepRestore"),
                   QStringLiteral("校验备份清单后按分组写回设备"));
        addHeader(QStringLiteral("── 工具 ──"));
        addAction(QStringLiteral("自定义地址读回"), QStringLiteral("customRead"),
                   QStringLiteral("按手工输入的物理地址 / 长度读回裸数据（512 对齐）"));
        addAction(QStringLiteral("自定义地址写入"), QStringLiteral("customWrite"),
                   QStringLiteral("按手工输入的物理地址 / 长度写入裸镜像（512 对齐）"));
        addAction(QStringLiteral("自定义地址擦除"), QStringLiteral("customErase"),
                   QStringLiteral("按手工输入的物理地址 / 长度擦除（不可回滚）"));
        addAction(QStringLiteral("展开 sparse 镜像"), QStringLiteral("sparseExpand"),
                   QStringLiteral("把 Android sparse 镜像展开成 raw（内置 simg2img）"));
        addAction(QStringLiteral("解包 super.img"), QStringLiteral("superUnpack"),
                   QStringLiteral("原生解包 Android 动态分区到目录（内置 lpunpack）"));
        // 占位项与分组标题不可选（点它们不该触发任何动作）。
        for (int i = 0; i < m_advancedCombo->count(); ++i) {
            if (m_advancedCombo->itemData(i).toString().isEmpty()) {
                if (auto* model = qobject_cast<QStandardItemModel*>(m_advancedCombo->model()))
                    if (auto* item = model->item(i)) item->setEnabled(false);
            }
        }
    }
    connect(m_advancedCombo, QOverload<int>::of(&QComboBox::activated), this,
            [this](int index) {
                const QString action = m_advancedCombo->itemData(index).toString();
                m_advancedCombo->setCurrentIndex(0);
                if (action.isEmpty()) return;
                if (action == QLatin1String("readGpt")) {
                    readDeviceGpt();
                } else if (action == QLatin1String("readAllLuns")) {
                    readAllLuns();
                } else if (action == QLatin1String("storageUfs")) {
                    m_storageCombo->setCurrentIndex(0);
                    updateActionButtons();
                } else if (action == QLatin1String("storageEmmc")) {
                    m_storageCombo->setCurrentIndex(1);
                    updateActionButtons();
                } else if (action == QLatin1String("bootDa")) {
                    bootDaNow();
                } else if (action == QLatin1String("gptBackup")) {
                    backupGpt();
                } else if (action == QLatin1String("gptVerify")) {
                    verifyGptBackup();
                } else if (action == QLatin1String("gptRestore")) {
                    restoreGptBackup();
                } else if (action == QLatin1String("gptRebuild")) {
                    rebuildGptFromScatter();
                } else if (action == QLatin1String("openFirmware")) {
                    openFirmwarePackage();
                } else if (action == QLatin1String("deepBackup")) {
                    deepBackupSelected();
                } else if (action == QLatin1String("deepRestore")) {
                    deepRestore();
                } else if (action == QLatin1String("customRead")) {
                    customAddressJob(QStringLiteral("read"));
                } else if (action == QLatin1String("customWrite")) {
                    customAddressJob(QStringLiteral("write"));
                } else if (action == QLatin1String("customErase")) {
                    customAddressJob(QStringLiteral("erase"));
                } else if (action == QLatin1String("sparseExpand")) {
                    expandSparseImage();
                } else if (action == QLatin1String("superUnpack")) {
                    unpackSuperImage();
                }
            });
    tabLayout->addWidget(m_advancedCombo);

    // 「读分区表」原来在这里，已并入「高级功能 ▾」。
    // 保留按钮对象（成员仍被 updateActionButtons / 忙碌态引用），但不进布局。
    m_readGptButton = new QPushButton(QStringLiteral("读分区表"), tabs);
    m_readGptButton->setObjectName(QStringLiteral("btnSecondary"));
    m_readGptButton->setVisible(false);
    m_busyButtons.append(m_readGptButton);
    connect(m_readGptButton, &QPushButton::clicked, this, [this] { readDeviceGpt(); });

    layout->addWidget(tabs);

    // ── 卡片主体：套滚动区（小窗口下滚动，而不是把分区表压成一条缝）──────
    auto* body = new QWidget(card);
    auto* bodyLayout = new QVBoxLayout(body);
    bodyLayout->setContentsMargins(10, 3, 10, 0);
    bodyLayout->setSpacing(8);

    bodyLayout->addWidget(m_notify);

    // ── 设备读数行 + 连接 / 断开 ───────────────────────────────────────
    // 🔴 2026-11 重排：旧版把「设备 / 芯片 / HW code 三个读数 + 存储下拉 +
    //    连接 / 断开」全塞在同一行 —— 这一行的最小宽 600+，而左卡在 1152 窗口
    //    下只有 ~440px 可用，于是整张卡被压扁、里面又拉出横向滚动条。
    //    拆成两行：读数一行、连接参数一行；两行各自最宽不到 400。
    auto* readingsRow = new QHBoxLayout;
    readingsRow->setSpacing(14);
    auto makeReading = [this](const QString& label, QLabel** value) {
        auto* box = new QWidget(this);
        auto* row = new QHBoxLayout(box);
        row->setContentsMargins(0, 0, 0, 0);
        row->setSpacing(4);
        auto* key = new QLabel(label, box);
        key->setObjectName(QStringLiteral("statusLabel"));
        *value = new QLabel(QStringLiteral("-"), box);
        (*value)->setObjectName(QStringLiteral("statusValue"));
        row->addWidget(key);
        row->addWidget(*value);
        return box;
    };
    readingsRow->addWidget(makeReading(QStringLiteral("设备:"), &m_deviceValue));
    readingsRow->addWidget(makeReading(QStringLiteral("芯片:"), &m_chipValue));
    readingsRow->addWidget(makeReading(QStringLiteral("HW code:"), &m_hwCodeValue));
    readingsRow->addStretch(1);
    bodyLayout->addLayout(readingsRow);

    auto* deviceRow = new QHBoxLayout;
    deviceRow->setSpacing(8);

    auto* storageKey = new QLabel(QStringLiteral("存储"), card);
    storageKey->setObjectName(QStringLiteral("statusLabel"));
    deviceRow->addWidget(storageKey);
    m_storageCombo = new QComboBox(card);
    m_storageCombo->setObjectName(QStringLiteral("lunCombo"));
    m_storageCombo->addItem(QStringLiteral("UFS"), static_cast<int>(kc::mtk::StorageType::Ufs));
    m_storageCombo->addItem(QStringLiteral("eMMC"), static_cast<int>(kc::mtk::StorageType::Emmc));
    m_storageCombo->setFixedWidth(82);
    m_storageCombo->setToolTip(QStringLiteral(
        "读设备分区表时用的存储类型；载入 scatter 后以 scatter 自带的 storage 为准"));
    connect(m_storageCombo, QOverload<int>::of(&QComboBox::currentIndexChanged), this,
            [this](int) { updateActionButtons(); });
    deviceRow->addWidget(m_storageCombo);
    deviceRow->addStretch(1);

    m_disconnectButton = new QPushButton(QStringLiteral("断开连接"), card);
    setButtonRole(m_disconnectButton, ButtonRole::Secondary);
    m_disconnectButton->setEnabled(false);
    connect(m_disconnectButton, &QPushButton::clicked, this, [this] { disconnectDevice(); });
    deviceRow->addWidget(m_disconnectButton);

    m_connectButton = new QPushButton(QStringLiteral("连接设备"), card);
    // 本页的主操作是「写入」（downloadButton），连接只是进入页面的前置动作 →
    // 描边次级按钮，把唯一的强调色留给写入。
    setButtonRole(m_connectButton, ButtonRole::Secondary);
    m_connectButton->setToolTip(QStringLiteral(
        "扫描 MTK BROM 口 → 握手 → 读芯片 ID → 引导 DA（选了 DA 文件就顺带引导）"));
    m_busyButtons.append(m_connectButton);
    connect(m_connectButton, &QPushButton::clicked, this, [this] { connectDevice(); });
    deviceRow->addWidget(m_connectButton);
    bodyLayout->addLayout(deviceRow);

    // ── scatter 行 ──────────────────────────────────────────────────────
    auto* scatterRow = new QHBoxLayout;
    scatterRow->setSpacing(8);
    auto* scatterLabel = new QLabel(QStringLiteral("Scatter:"), card);
    scatterLabel->setObjectName(QStringLiteral("statusLabel"));
    scatterRow->addWidget(scatterLabel);

    m_scatterEdit = new QLineEdit(card);
    m_scatterEdit->setPlaceholderText(
        QStringLiteral("可选：线刷包的 scatter.txt（分区表 + 镜像清单）。没有也能「读设备分区表」"));
    m_scatterEdit->setReadOnly(true);
    scatterRow->addWidget(m_scatterEdit, 1);

    m_browseButton = new QPushButton(QStringLiteral("浏览…"), card);
    // 主操作是「写入」，选 scatter 是前置动作 → 描边次级。
    setButtonRole(m_browseButton, ButtonRole::Secondary, true);
    m_busyButtons.append(m_browseButton);
    connect(m_browseButton, &QPushButton::clicked, this, [this] { pickScatterFile(); });
    scatterRow->addWidget(m_browseButton);

    m_reparseButton = new QPushButton(QStringLiteral("重新解析"), card);
    setButtonRole(m_reparseButton, ButtonRole::Ghost, true);
    m_reparseButton->setEnabled(false);
    connect(m_reparseButton, &QPushButton::clicked, this, [this] { reparseScatter(); });
    scatterRow->addWidget(m_reparseButton);
    bodyLayout->addLayout(scatterRow);

    // ── DA 行 ───────────────────────────────────────────────────────────
    auto* daRow = new QHBoxLayout;
    daRow->setSpacing(8);
    auto* daLabel = new QLabel(QStringLiteral("DA 文件:"), card);
    daLabel->setObjectName(QStringLiteral("statusLabel"));
    daRow->addWidget(daLabel);

    m_daEdit = new QLineEdit(card);
    m_daEdit->setPlaceholderText(
        QStringLiteral("MTK_AllInOne_DA.bin（读分区表 / 读写分区都需要；BROM 自身只认芯片）"));
    m_daEdit->setReadOnly(true);
    daRow->addWidget(m_daEdit, 1);

    m_daBrowseButton = new QPushButton(QStringLiteral("浏览…"), card);
    setButtonRole(m_daBrowseButton, ButtonRole::Secondary, true);
    m_busyButtons.append(m_daBrowseButton);
    connect(m_daBrowseButton, &QPushButton::clicked, this, [this] { pickDaFile(); });
    daRow->addWidget(m_daBrowseButton);

    // 🔴 2026-11-04：这两个按钮已并入页签条的「高级功能 ▾」下拉 —— 与 EDL 页
    //    把维护动作收进下拉是同一个口径，也让这一行从 5 个控件降到 2 个。
    //    对象仍保留（updateActionButtons 要管它们的可用态），只是不进布局。
    m_daBootButton = new QPushButton(QStringLiteral("引导 DA"), card);
    m_daBootButton->setObjectName(QStringLiteral("btnSecondary"));
    m_daBootButton->setEnabled(false);
    m_daBootButton->setVisible(false);
    m_daBootButton->setToolTip(QStringLiteral("用当前 DA 文件引导（连接设备后可随时重试）"));
    connect(m_daBootButton, &QPushButton::clicked, this, [this] { bootDaNow(); });

    m_readAllLunsButton = new QPushButton(QStringLiteral("读全部 LUN"), card);
    m_readAllLunsButton->setObjectName(QStringLiteral("btnSecondary"));
    m_readAllLunsButton->setVisible(false);
    m_readAllLunsButton->setToolTip(QStringLiteral(
        "依次读取该存储类型下所有 LUN 的分区表（UFS 6 个 / eMMC 8 个），合并成一张表；"
        "读不到的 LUN 自动跳过"));
    m_busyButtons.append(m_readAllLunsButton);
    connect(m_readAllLunsButton, &QPushButton::clicked, this, [this] { readAllLuns(); });
    bodyLayout->addLayout(daRow);

    // ── 镜像目录行 ─────────────────────────────────────────────────────
    auto* imageRow = new QHBoxLayout;
    imageRow->setSpacing(8);
    auto* imageLabel = new QLabel(QStringLiteral("镜像目录:"), card);
    imageLabel->setObjectName(QStringLiteral("statusLabel"));
    imageRow->addWidget(imageLabel);

    m_imageDirEdit = new QLineEdit(card);
    m_imageDirEdit->setPlaceholderText(
        QStringLiteral("可选：按分区名自动匹配 <分区>.img / .bin；读回默认存这里"));
    m_imageDirEdit->setReadOnly(true);
    imageRow->addWidget(m_imageDirEdit, 1);

    m_imageDirButton = new QPushButton(QStringLiteral("目录…"), card);
    setButtonRole(m_imageDirButton, ButtonRole::Secondary, true);
    m_busyButtons.append(m_imageDirButton);
    connect(m_imageDirButton, &QPushButton::clicked, this, [this] {
        QString start = m_imageDir;
        if (start.isEmpty() && !m_scatterPath.isEmpty()) start = QFileInfo(m_scatterPath).absolutePath();
        const QString dir = QFileDialog::getExistingDirectory(
            this, QStringLiteral("选择镜像目录"), start);
        if (dir.isEmpty()) return;
        m_imageDir = dir;
        m_imageDirEdit->setText(QDir::toNativeSeparators(dir));
        setInfoReadbackPath(readbackDirectory());
        autoMatchImages();
        updateActionButtons();
    });
    imageRow->addWidget(m_imageDirButton);
    bodyLayout->addLayout(imageRow);

    // ── 动作行 ──────────────────────────────────────────────────────────
    // 2026-11 重排：这一行原来把 5 个动作按钮 + 来源下拉 + 搜索框塞在一起
    // （最小宽 620+），是左卡横向滚动条的另一半原因。现在：
    //   · 动作行只留「全选 / 全不选 / 读回 / 写入 / 擦除」（~340px）；
    //   · 来源筛选与搜索挪到表格正上方单独一行 —— 筛选本来就该贴着表格。
    auto* actionRow = new QHBoxLayout;
    actionRow->setSpacing(6);
    m_selectAllButton = new QPushButton(QStringLiteral("全选"), card);
    m_selectNoneButton = new QPushButton(QStringLiteral("全不选"), card);
    for (QPushButton* b : { m_selectAllButton, m_selectNoneButton }) {
        setButtonRole(b, ButtonRole::Ghost, true);
        // 别用 setMinimumWidth：「全不选」三个字在 56px 里会被压成「全不」。
        // 让它按 sizeHint 走，几个按钮总宽仍放得下（这一行还有 Stretch）。
        b->setSizePolicy(QSizePolicy::Fixed, QSizePolicy::Fixed);
        b->setEnabled(false);
    }
    connect(m_selectAllButton, &QPushButton::clicked, this, [this] { setAllChecks(true); });
    connect(m_selectNoneButton, &QPushButton::clicked, this, [this] { setAllChecks(false); });
    actionRow->addWidget(m_selectAllButton);
    actionRow->addWidget(m_selectNoneButton);
    actionRow->addSpacing(6);

    m_readbackButton = new QPushButton(QStringLiteral("读回"), card);
    m_readbackButton->setToolTip(QStringLiteral(
        "把勾选的分区经 DA 的 READ_DATA 读回，落盘到镜像目录（没选目录时用 readback/）"));
    m_eraseButton = new QPushButton(QStringLiteral("擦除"), card);
    m_eraseButton->setToolTip(QStringLiteral("经 DA 的 FORMAT 擦除勾选分区（不可回滚，会二次确认）"));
    // 2.3.6：页头（标题 + 主操作）按用户反馈整体删除后，「写入」随页头一起消失 ——
    // 动作行只剩 全选 / 全不选 / 读回 / 擦除，整页找不到写入入口（「写入」唯一的
    // 挂载点 contributeHeaderActions 随页头删除而空转）。主操作归位回动作行最右，
    // 与 EDL 底栏「…擦除 写入(Primary)」同一节奏；Primary 全屏只此一个。
    m_downloadButton = new QPushButton(QStringLiteral("写入"), card);
    m_downloadButton->setToolTip(QStringLiteral("把勾选分区对应的镜像经 DA 的 WRITE_DATA 写入（全速）"));
    // 擦除是危险动作（红描边）；读回次级；写入主操作。
    setButtonRole(m_readbackButton, ButtonRole::Secondary);
    setButtonRole(m_eraseButton, ButtonRole::Danger);
    setButtonRole(m_downloadButton.data(), ButtonRole::Primary);
    m_busyButtons.append(m_readbackButton);
    m_busyButtons.append(m_eraseButton);
    m_busyButtons.append(m_downloadButton.data());
    actionRow->addWidget(m_readbackButton);
    actionRow->addWidget(m_eraseButton);
    actionRow->addWidget(m_downloadButton.data());
    m_readbackButton->setProperty("edlRole", QStringLiteral("readPartition"));
    m_eraseButton->setProperty("edlRole", QStringLiteral("erase"));
    m_downloadButton->setProperty("edlRole", QStringLiteral("write"));
    // ⚠️ 历史问题（2026-11 排查发现）：这三个动作按钮在 HEAD 里就没有连过线，
    //    downloadSelected() 全仓只有定义、没有调用点 —— 「写入」点了没反应。
    //    归位到动作行时按本页注释的既定意图把线接上（downloadSelected 内部自带
    //    ensureLicensed / 忙碌闸门 / 空表检查，直接连是安全的）。
    // 2026-11-18：读回 / 擦除当时只修了「写入」，两个按钮依然没连（点了没反应）。
    //    readbackSelected / eraseSelected 结构与 downloadSelected 同款（授权闸门 /
    //    忙碌闸门 / 空表检查 / 保护分区两步确认），直接接即可；擦除自带不可回滚
    //    确认框，不存在误触风险。
    connect(m_downloadButton, &QPushButton::clicked, this, &MtkFlashPage::downloadSelected);
    connect(m_readbackButton, &QPushButton::clicked, this, &MtkFlashPage::readbackSelected);
    connect(m_eraseButton, &QPushButton::clicked, this, &MtkFlashPage::eraseSelected);

    // 🔴 「停止」**不在这张卡里**：它和 EDL 页一样挂在右卡进度条旁边
    //    （见 buildRightCard 的 progressLayout）。同一轮里先 addWidget 到
    //    左卡、再 addWidget 到右卡，Qt 会把它从左卡布局里摘走 —— 表现是
    //    「左卡少一个按钮」，查起来很费劲。所以只在右卡创建一次。

    // ── 选项行（2026-11-04 与 EDL 页对齐）────────────────────────────────
    // EDL 左卡在动作行之上有一排复选框（自动重启 / VIP / 生成 XML / 保护分区 /
    // 留数据 / 读信息）。MTK 之前一个都没有 —— 两页并排看，左卡底部少一行，
    // 「动作行」直接贴到表格下沿，是「不像一套 UI」里最显眼的一处。
    // 这里补三项语义对得上的（MTK 没有 XML / VIP 那套概念，不硬凑）。
    auto* optionsRow = new QHBoxLayout;
    optionsRow->setSpacing(6);
    m_autoRebootCheck = new QCheckBox(QStringLiteral("自动重启"), card);
    m_autoRebootCheck->setToolTip(
        QStringLiteral("写入 / 读回 / 擦除完成后自动让设备从 DA 退出并重启回系统"));
    m_autoRebootCheck->setChecked(
        QSettings().value(QStringLiteral("mtk/autoReboot"), false).toBool());
    connect(m_autoRebootCheck, &QCheckBox::toggled, this, [](bool checked) {
        QSettings().setValue(QStringLiteral("mtk/autoReboot"), checked);
    });

    m_protectPartitionsCheck = new QCheckBox(QStringLiteral("保护分区"), card);
    m_protectPartitionsCheck->setToolTip(
        QStringLiteral("跳过校准 / 基带 / NV 类关键分区（preloader、nvram、nvdata、"
                       "persist、seccfg 等）；写坏它们不可恢复"));
    m_protectPartitionsCheck->setChecked(
        QSettings().value(QStringLiteral("mtk/protectPartitions"), true).toBool());
    connect(m_protectPartitionsCheck, &QCheckBox::toggled, this, [this](bool checked) {
        QSettings().setValue(QStringLiteral("mtk/protectPartitions"), checked);
        applyFilter(m_filterEdit ? m_filterEdit->text().trimmed() : QString());
        updateActionButtons();
    });

    m_verifyCheck = new QCheckBox(QStringLiteral("写入后校验"), card);
    m_verifyCheck->setToolTip(
        QStringLiteral("写入完成后按分区回读前若干扇区做逐字节比对（慢一些，但能立刻发现写坏）"));
    m_verifyCheck->setChecked(
        QSettings().value(QStringLiteral("mtk/verifyAfterWrite"), false).toBool());
    connect(m_verifyCheck, &QCheckBox::toggled, this, [](bool checked) {
        QSettings().setValue(QStringLiteral("mtk/verifyAfterWrite"), checked);
    });

    optionsRow->addWidget(m_autoRebootCheck);
    optionsRow->addWidget(m_protectPartitionsCheck);
    optionsRow->addWidget(m_verifyCheck);
    // XML DA（实验性）：与 XFlash 互斥的文本 DA 路径，**从未真机验证**。
    // 默认关闭；开启后引导失败设备必须重新拔插回 BROM（DA 通道一旦交出去不可复用）。
    m_experimentalXmlDaCheck = new QCheckBox(QStringLiteral("XML DA（实验性）"), card);
    m_experimentalXmlDaCheck->setToolTip(QStringLiteral(
        "走文本 DA（MTK_DA_v6 / XML 协议）而不是 XFlash（二进制 DA）引导。\n"
        "整条路径没有真机验证过 —— 仅用于实机验证该路径的开发者。\n"
        "引导失败后设备必须重新拔插回 BROM 才能重试（XFlash 通道不可复用）；\n"
        "看到效果后请反馈日志。"));
    m_experimentalXmlDaCheck->setChecked(
        QSettings().value(QStringLiteral("mtk/experimentalXmlDa"), false).toBool());
    connect(m_experimentalXmlDaCheck, &QCheckBox::toggled, this, [this](bool checked) {
        QSettings().setValue(QStringLiteral("mtk/experimentalXmlDa"), checked);
        logInfo(checked
                    ? QStringLiteral("已启用 XML DA（实验性，未真机验证）")
                    : QStringLiteral("已关闭 XML DA，恢复 XFlash（二进制 DA）路径"));
    });
    optionsRow->addWidget(m_experimentalXmlDaCheck);
    optionsRow->addStretch();
    // 注意：optionsRow / actionRow 的 addLayout 在**表格之后**（见下方），
    // 保证「动作按钮贴在卡片底部」这一顺序与 EDL 页一致。

    actionRow->addStretch();

    // ── 筛选行（来源 + 搜索，贴在表格正上方）─────────────────────────────
    // 来源筛选：多 LUN 合并后一张表里会有几百个分区，按来源收窄是刚需。
    // 只有一个来源时自动隐藏（见 rebuildSourceCombo）。
    auto* filterRow = new QHBoxLayout;
    filterRow->setSpacing(8);
    m_sourceCombo = new QComboBox(card);
    m_sourceCombo->setObjectName(QStringLiteral("lunCombo"));
    m_sourceCombo->setFixedWidth(140);
    m_sourceCombo->setToolTip(QStringLiteral("按数据源筛选：每个 GPT LUN 一组，scatter 单独一组"));
    m_sourceCombo->addItem(QStringLiteral("全部来源"), QString());
    m_sourceCombo->setVisible(false);
    connect(m_sourceCombo, QOverload<int>::of(&QComboBox::currentIndexChanged), this,
            [this](int) { applyFilter(m_filterEdit ? m_filterEdit->text().trimmed() : QString()); });
    filterRow->addWidget(m_sourceCombo);

    m_filterEdit = new QLineEdit(card);
    m_filterEdit->setPlaceholderText(QStringLiteral("搜索分区"));
    m_filterEdit->setClearButtonEnabled(true);
    m_filterEdit->setMinimumWidth(120);
    m_filterEdit->setMaximumWidth(200);
    connect(m_filterEdit, &QLineEdit::textChanged, this, [this](const QString& text) {
        applyFilter(text.trimmed());
    });
    filterRow->addWidget(m_filterEdit, 1);

    // ── 分区表 ──────────────────────────────────────────────────────────
    // 筛选行紧跟表格：来源下拉 + 搜索框都在表格正上方，扫表时手不用横跨半屏。
    bodyLayout->addLayout(filterRow);

    // 🔴 2026-11-04：表格挪到选项行 / 动作行**之前** —— EDL 左卡的顺序是
    //    「配置行 → 表格 → 提示 → 选项行 → 动作行」，动作按钮永远贴在卡片底部。
    //    MTK 原来把表格放在最后，于是动作行悬在表格上方、表格自己贴底，
    //    两页并排看下半部分的节奏完全不同。
    m_table = new QTableWidget(card);
    m_table->setObjectName(QStringLiteral("partitionTable"));
    m_table->setColumnCount(6);
    m_table->setSelectionBehavior(QAbstractItemView::SelectRows);
    m_table->setSelectionMode(QAbstractItemView::NoSelection);
    m_table->setEditTriggers(QAbstractItemView::NoEditTriggers);
    m_table->verticalHeader()->setVisible(false);
    m_table->setAlternatingRowColors(true);
    // 表头一次性铺好（未加载任何数据源时也必须是列名，不能露出 Qt 默认的 1/2/3…）。
    applyHeaderLayout();
    // 空表占位文案（BasePage::showEvent 的默认「暂无数据」太通用）：
    // 这里直接挂定制文案，BasePage 的 auto-attach 幂等返回现有条目，不会覆盖。
    TableEmptyHint::attach(m_table, QStringLiteral(
        "还没有分区表 · 连接设备并引导 DA 后点「高级功能 ▾ → 读分区表」，\n"
        "或点「浏览…」载入 scatter.txt"));
    m_table->setMinimumHeight(170);
    connect(m_table, &QTableWidget::cellDoubleClicked, this, [this](int row, int column) {
        if (column == kColFile) pickImageFor(row);
    });
    // 🔴 勾选态写回数据模型。旧版只在表格项上打勾，refreshTable() 一跑就没了。
    connect(m_table, &QTableWidget::itemChanged, this, [this](QTableWidgetItem* item) {
        if (!item || item->column() != kColCheck) return;
        if (m_updatingTable) return;
        const int row = item->row();
        if (row < 0 || row >= m_rows.size()) return;
        m_rows[row].enabled = item->checkState() == Qt::Checked;
        updateCheckSummary();
        updateActionButtons();
    });
    bodyLayout->addWidget(m_table, 1);

    m_checkedCountLabel = new QLabel(card);
    m_checkedCountLabel->setObjectName(QStringLiteral("settingsHint"));
    m_checkedCountLabel->setContentsMargins(2, 0, 2, 0);
    m_checkedCountLabel->setWordWrap(true);
    bodyLayout->addWidget(m_checkedCountLabel);

    bodyLayout->addLayout(optionsRow);
    bodyLayout->addLayout(actionRow);

    auto* scroll = new QScrollArea(card);
    scroll->setObjectName(QStringLiteral("mtkBodyScroll"));
    scroll->setWidgetResizable(true);
    scroll->setFrameShape(QFrame::NoFrame);
    // 只允许纵向滚动：内容宽已经按 ~400px 重排过，横向滚动在任何一档窗口
    // 都不该出现 —— 出现就等于某一行控件又被写宽了，应该是继续拆行而不是
    // 让用户左右拖。
    scroll->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    scroll->setVerticalScrollBarPolicy(Qt::ScrollBarAsNeeded);
    scroll->setAttribute(Qt::WA_TranslucentBackground, true);
    scroll->viewport()->setAutoFillBackground(false);
    scroll->setWidget(body);
    layout->addWidget(scroll, 1);
    return card;
}

QWidget* MtkFlashPage::buildRightCard()
{
    auto* card = new QFrame(this);
    card->setObjectName(QStringLiteral("card"));
    auto* layout = new QVBoxLayout(card);
    layout->setContentsMargins(0, 0, 0, 10);
    layout->setSpacing(0);

    // ── 日志抬头（与 EDL 页 sectionHeader 同款）────────────────────────
    auto* logHeaderWidget = new QFrame(card);
    logHeaderWidget->setObjectName(QStringLiteral("sectionHeader"));
    logHeaderWidget->setFixedHeight(40);
    auto* logHeader = new QHBoxLayout(logHeaderWidget);
    logHeader->setContentsMargins(14, 0, 11, 0);
    auto* logTitle = new QLabel(QStringLiteral("操作日志"), logHeaderWidget);
    logTitle->setObjectName(QStringLiteral("sectionTitle"));

    // 🔴 2026-11-04：抬头补齐 EDL 页那三个按钮（Debug / 导出 / 清空）。
    //    MTK 之前只有一个「清空」，而 EDL 是同款抬头 + 三件套 —— 两页并排看
    //    右上角宽度差一大截，正是用户说的「不像一套 UI」。
    auto* debugLog = new QPushButton(QStringLiteral("Debug"), logHeaderWidget);
    debugLog->setObjectName(QStringLiteral("debugButton"));
    debugLog->setCheckable(true);
    debugLog->setToolTip(
        QStringLiteral("开启后显示 BROM / DA 的原始帧、命令与重试等完整日志"));

    auto* exportLog = new QPushButton(QStringLiteral("导出"), logHeaderWidget);
    exportLog->setObjectName(QStringLiteral("btnSecondary"));
    exportLog->setCursor(Qt::PointingHandCursor);
    exportLog->setToolTip(QStringLiteral("把当前日志导出为 .txt（内容 = 你现在看到的内容）"));

    auto* clearLog = new QPushButton(QStringLiteral("清空"), logHeaderWidget);
    clearLog->setObjectName(QStringLiteral("btnSecondary"));
    clearLog->setCursor(Qt::PointingHandCursor);

    // 第二轮版式（2026-11）：这张右栏卡是手搭双段结构（日志 + 设备信息），用不了
    // UiKit::Card::setCollapsible —— 就地给日志段加同款收起按钮，只折日志本体，
    // 抬头与下面的设备信息段不动。
    auto* collapseLog = new QPushButton(QStringLiteral("收起"), logHeaderWidget);
    setButtonRole(collapseLog, ButtonRole::Ghost, true);
    collapseLog->setToolTip(QStringLiteral("收起日志只留抬头，再点展开"));

    logHeader->addWidget(logTitle);
    logHeader->addStretch();
    logHeader->addWidget(debugLog);
    logHeader->addWidget(exportLog);
    logHeader->addWidget(clearLog);
    logHeader->addWidget(collapseLog);
    layout->addWidget(logHeaderWidget);

    auto* log = new LogView(card);
    log->setObjectName(QStringLiteral("logView"));
    log->setContentsMargins(8, 8, 8, 0);
    log->setMinimumHeight(170);
    log->setMaximumHeight(280);
    registerLogView(log);
    connect(clearLog, &QPushButton::clicked, this, [log] { log->clear(); });
    connect(collapseLog, &QPushButton::clicked, this, [this, collapseLog, log] {
        const bool nowHidden = !log->isVisible();
        log->setVisible(!nowHidden);
        collapseLog->setText(nowHidden ? QStringLiteral("收起") : QStringLiteral("展开"));
    });
    // Debug 档位跟全局「日志详细」开关走（与 EDL 页同一口径：用户在控制中心
    // 拨过一次，进本页就该是那个档，而不是被这里按回「常规」）。
    const bool detailed = LogView::globalDebugVisible();
    log->setDebugVisible(detailed);
    debugLog->setChecked(detailed);
    debugLog->setText(detailed ? QStringLiteral("Debug：完整") : QStringLiteral("Debug"));
    connect(debugLog, &QPushButton::toggled, this, [debugLog, log](bool checked) {
        debugLog->setText(checked ? QStringLiteral("Debug：完整") : QStringLiteral("Debug"));
        if (log) log->setDebugVisible(checked);
    });
    connect(exportLog, &QPushButton::clicked, this, [this, log] {
        if (!log) return;
        const QString text = log->toPlainText();
        if (text.trimmed().isEmpty()) {
            ThemedMessageBox::information(this, QStringLiteral("导出日志"),
                                          QStringLiteral("当前日志是空的，没有可导出的内容。"));
            return;
        }
        const QString initialDir =
            QSettings()
                .value(QStringLiteral("export/logDirectory"),
                       QStandardPaths::writableLocation(QStandardPaths::DocumentsLocation))
                .toString();
        const QString suggested = QDir(initialDir).filePath(
            QStringLiteral("KunClient-MTK日志-%1.txt")
                .arg(QDateTime::currentDateTime().toString(QStringLiteral("yyyyMMdd-HHmmss"))));
        const QString path = QFileDialog::getSaveFileName(
            this, QStringLiteral("导出 MTK 日志"), suggested,
            QStringLiteral("文本文件 (*.txt);;所有文件 (*.*)"));
        if (path.isEmpty()) return;
        QSettings().setValue(QStringLiteral("export/logDirectory"),
                             QFileInfo(path).absolutePath());
        QFile out(path);
        if (!out.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
            ThemedMessageBox::warning(
                this, QStringLiteral("导出日志"),
                QStringLiteral("写入文件失败：%1").arg(QDir::toNativeSeparators(path)));
            return;
        }
        out.write(text.toUtf8());
        out.close();
        logInfo(QStringLiteral("日志已导出 → %1").arg(QDir::toNativeSeparators(path)));
    });
    layout->addWidget(log, 1);

    // ── 设备信息抬头 ────────────────────────────────────────────────────
    auto* infoHeader = new QFrame(card);
    infoHeader->setObjectName(QStringLiteral("sectionHeader"));
    infoHeader->setFixedHeight(43);
    auto* infoHeaderLayout = new QHBoxLayout(infoHeader);
    infoHeaderLayout->setContentsMargins(14, 0, 0, 0);
    auto* infoTitle = new QLabel(QStringLiteral("设备信息"), infoHeader);
    infoTitle->setObjectName(QStringLiteral("sectionTitle"));
    infoHeaderLayout->addWidget(infoTitle);
    infoHeaderLayout->addStretch();
    layout->addWidget(infoHeader);

    auto* infoBody = new QWidget(card);
    // 🔴 2026-11-04：与 EDL 右卡对齐 —— EDL 的设备信息是 3 列 × 4 行、minHeight 132，
    //    MTK 原来是 3 列 × 2 行、108，右卡底部因此比 EDL 空出一截，两页并排看
    //    下半部分对不齐。这里补到 3 行并把高度对齐。
    infoBody->setMinimumHeight(132);
    auto* infoGrid = new QGridLayout(infoBody);
    infoGrid->setContentsMargins(14, 7, 14, 7);
    infoGrid->setHorizontalSpacing(28);
    infoGrid->setVerticalSpacing(6);
    infoGrid->addWidget(makeInfoCell(QStringLiteral("端口"), &m_infoPortValue), 0, 0);
    infoGrid->addWidget(makeInfoCell(QStringLiteral("分区数"), &m_infoPartCountValue), 0, 1);
    infoGrid->addWidget(makeInfoCell(QStringLiteral("DA"), &m_infoDaValue), 0, 2);
    infoGrid->addWidget(makeInfoCell(QStringLiteral("数据源"), &m_infoSourceValue), 1, 0);
    infoGrid->addWidget(makeInfoCell(QStringLiteral("读回目录"), &m_infoReadbackValue), 1, 1);
    // 路径没有空格可断行：wordWrap 会在随机位置折行（界面上像乱码），改成
    // 单行 + ElideMiddle 按可用宽收口，悬停 tooltip 给完整路径。
    m_infoReadbackValue->setWordWrap(false);
    // 网格列宽随 splitter 拖动变化（不触发页面 resizeEvent），用 eventFilter 跟住 label。
    m_infoReadbackValue->installEventFilter(this);
    // 第 2 行补两项：与 EDL 的 3 列网格保持同样的填充密度（只放 5 个会让
    // 右下角空一大块，网格看起来是「没填完」）。
    // 🔴 不能复用 m_chipValue / m_hwCodeValue —— 那两个 QLabel 已经挂在左卡的
    //    设备读数行里，同一个控件再 addWidget 到第二个布局会被 Qt 从第一个布局里
    //    摘走（表现是「左卡少两项读数」），所以这里用独立的新格子。
    infoGrid->addWidget(makeInfoCell(QStringLiteral("存储类型"), &m_infoStorageTypeValue), 1, 2);
    infoGrid->addWidget(makeInfoCell(QStringLiteral("LUN 数"), &m_infoLunCountValue), 2, 0);
    infoGrid->setColumnStretch(0, 1);
    infoGrid->setColumnStretch(1, 1);
    infoGrid->setColumnStretch(2, 1);
    layout->addWidget(infoBody);

    // ── 状态条 + 进度 + 重启 ────────────────────────────────────────────
    m_stateBanner = new QLabel(QStringLiteral("连接设备后即可开始操作"), card);
    m_stateBanner->setObjectName(QStringLiteral("stateBanner"));
    // 用 minimumHeight 而不是 fixedHeight：状态文案换行时不该被截成一行
    // （1200 以下宽度下「连接设备后即可开始操作」会被挤出省略号）。
    m_stateBanner->setMinimumHeight(36);
    m_stateBanner->setContentsMargins(12, 6, 12, 6);
    m_stateBanner->setWordWrap(true);
    layout->addWidget(m_stateBanner);

    auto* progressArea = new QWidget(card);
    auto* progressLayout = new QGridLayout(progressArea);
    progressLayout->setContentsMargins(0, 9, 12, 0);
    progressLayout->setHorizontalSpacing(9);
    progressLayout->setVerticalSpacing(8);

    auto makeProgressCell = [](QWidget* parent, QProgressBar** bar, QLabel** label,
                               const QString& initial) {
        auto* cell = new QWidget(parent);
        auto* stack = new QGridLayout(cell);
        stack->setContentsMargins(0, 0, 0, 0);
        stack->setSpacing(0);
        *bar = new QProgressBar(cell);
        (*bar)->setRange(0, 1000);
        (*bar)->setValue(0);
        (*bar)->setTextVisible(false);
        *label = new QLabel(initial, cell);
        (*label)->setObjectName(QStringLiteral("progressOverlay"));
        (*label)->setAlignment(Qt::AlignCenter);
        (*label)->setAttribute(Qt::WA_TransparentForMouseEvents);
        stack->addWidget(*bar, 0, 0);
        stack->addWidget(*label, 0, 0);
        return cell;
    };
    auto* taskProgress = makeProgressCell(progressArea, &m_taskProgressBar, &m_taskProgressText,
                                          QStringLiteral("当前任务  0.0%"));
    auto* totalProgress = makeProgressCell(progressArea, &m_totalProgressBar, &m_totalProgressText,
                                           QStringLiteral("总体进度  0.0%"));
    m_taskProgressBar->setObjectName(QStringLiteral("taskProgressBar"));
    m_totalProgressBar->setObjectName(QStringLiteral("overallProgressBar"));
    m_speedText = new QLabel(QStringLiteral("速率  -"), card);
    m_speedText->setObjectName(QStringLiteral("speedText"));
    m_speedText->setMinimumWidth(96);
    m_speedText->setAlignment(Qt::AlignRight | Qt::AlignVCenter);
    // 速率是数字读数：等宽字体让「12.3 MB/s」与「9.8 MB/s」的小数点对齐。
    {
        QFont mono = QFontDatabase::systemFont(QFontDatabase::FixedFont);
        mono.setPointSizeF(m_speedText->font().pointSizeF());
        m_speedText->setFont(mono);
    }

    m_rebootButton = new QPushButton(QStringLiteral("重启到系统"), card);
    m_rebootButton->setObjectName(QStringLiteral("btnSecondary"));
    m_rebootButton->setCursor(Qt::PointingHandCursor);
    m_rebootButton->setToolTip(QStringLiteral("让设备从 DA 退出并重启回系统"));
    connect(m_rebootButton, &QPushButton::clicked, this, [this] { rebootToSystem(); });

    // 「停止」在这里创建（唯一一处）—— 与 EDL 页一样摆在进度条旁边。
    m_stopButton = new QPushButton(QStringLiteral("■  停止"), card);
    m_stopButton->setObjectName(QStringLiteral("btnDangerSolid"));
    m_stopButton->setCursor(Qt::PointingHandCursor);
    m_stopButton->setEnabled(false);
    m_stopButton->setToolTip(QStringLiteral("中止当前写入 / 读回 / 擦除（设备侧不会回滚已写入的数据）"));
    connect(m_stopButton, &QPushButton::clicked, this, [this] {
        if (m_worker) m_worker->requestCancel();
        logWarning(QStringLiteral("已请求取消，等待当前数据块收尾…"));
    });

    progressLayout->addWidget(taskProgress, 0, 0, 1, 2);
    progressLayout->addWidget(m_speedText, 0, 2, 1, 2);
    progressLayout->addWidget(totalProgress, 1, 0, 1, 2);
    progressLayout->addWidget(m_rebootButton, 1, 2);
    progressLayout->addWidget(m_stopButton, 1, 3);
    progressLayout->setColumnStretch(0, 1);
    progressLayout->setColumnStretch(1, 1);
    layout->addWidget(progressArea);

    m_infoPartCountValue->setText(QStringLiteral("0"));
    m_infoDaValue->setText(QStringLiteral("未引导"));
    m_infoSourceValue->setText(QStringLiteral("空"));
    setInfoReadbackPath(readbackDirectory());
    // 与 EDL 对齐补的两格（初值与左卡读数同口径）。
    if (m_infoStorageTypeValue)
        m_infoStorageTypeValue->setText(
            selectedStorage() == kc::mtk::StorageType::Ufs ? QStringLiteral("UFS")
                                                           : QStringLiteral("eMMC"));
    if (m_infoLunCountValue)
        m_infoLunCountValue->setText(
            QString::number(lunCountFor(selectedStorage())));
    return card;
}

QWidget* MtkFlashPage::makeInfoCell(const QString& title, QLabel** value)
{
    auto* cell = new QWidget(this);
    auto* column = new QVBoxLayout(cell);
    column->setContentsMargins(0, 0, 0, 0);
    column->setSpacing(2);
    auto* key = new QLabel(title, cell);
    key->setObjectName(QStringLiteral("infoKey"));
    *value = new QLabel(QStringLiteral("-"), cell);
    (*value)->setObjectName(QStringLiteral("infoValue"));
    (*value)->setTextInteractionFlags(Qt::TextSelectableByMouse);
    // 🔴 必须允许换行：读回目录是绝对路径（几十个字符），不换行时这个 QLabel
    //    的最小宽就是整条路径的宽度 —— 右卡最小宽被顶到 400+，与左栏合计
    //    超过 1152 窗口的内容区（旧版布局冒烟的裁切就是这么来的）。
    (*value)->setWordWrap(true);
    // 🔴 光靠 wordWrap 不够：读回目录是 Windows 绝对路径，没有空格可断行，
    //    QLabel 的最小宽会等于整条路径的宽度（实测把右卡最小宽顶到 406，
    //    1152 窗口下 splitter 只肯给 374 → 整卡被压扁）。
    //    读数本来就是「看不全可以看 tooltip」的信息，横向尺寸策略设为 Ignored
    //    让布局不拿它的 sizeHint 当最小宽。
    (*value)->setSizePolicy(QSizePolicy::Ignored, QSizePolicy::Preferred);
    QFont mono = QFontDatabase::systemFont(QFontDatabase::FixedFont);
    mono.setPointSizeF((*value)->font().pointSizeF());
    (*value)->setFont(mono);
    column->addWidget(key);
    column->addWidget(*value);
    return cell;
}

void MtkFlashPage::applyHeaderLayout()
{
    // 「来源」列只在**多数据源合并**时才有意义：只有一个 LUN / 只有 scatter 时，
    // 每行都写同一个 "LUN0"，白占一列宽度。所以按需增删这一列。
    const bool showSource = m_sources.size() > 1;
    m_table->setColumnCount(showSource ? 7 : 6);

    QStringList headers = { QString(),
                            QStringLiteral("分区"),
                            QStringLiteral("起始地址"),
                            QStringLiteral("大小"),
                            QStringLiteral("镜像文件"),
                            QStringLiteral("状态") };
    if (showSource) headers << QStringLiteral("来源");
    m_table->setHorizontalHeaderLabels(headers);

    auto* header = m_table->horizontalHeader();
    // 🔴 2026-11 重排：左卡在 1152 窗口下只有 ~470px（表格可用 ~430px）。
    //    旧列宽（30+104+88+68+66+62 + 最小 48 = 466）必出横向滚动条；
    //    现在按 430 以内重新分配，镜像列 Stretch 吃余量、其余列按内容收紧。
    header->setSectionResizeMode(kColCheck, QHeaderView::Fixed);
    m_table->setColumnWidth(kColCheck, 28);
    header->setSectionResizeMode(kColName, QHeaderView::Interactive);
    m_table->setColumnWidth(kColName, 88);
    header->setSectionResizeMode(kColAddr, QHeaderView::Interactive);
    m_table->setColumnWidth(kColAddr, 76);
    header->setSectionResizeMode(kColSize, QHeaderView::Interactive);
    m_table->setColumnWidth(kColSize, 60);
    // 镜像列吃掉剩下的宽度（给它一个下限，否则窄窗口下会压成一条缝）。
    header->setSectionResizeMode(kColFile, QHeaderView::Stretch);
    header->setMinimumSectionSize(40);
    header->setSectionResizeMode(kColStatus, QHeaderView::Interactive);
    m_table->setColumnWidth(kColStatus, 56);
    if (showSource) {
        header->setSectionResizeMode(kColSource, QHeaderView::Interactive);
        m_table->setColumnWidth(kColSource, 54);
    }
    header->setStretchLastSection(false);
    // 内容宽已按 430 重排，正常情况下不需要横向滚动；真溢出了也要能滚，
    // 但绝不靠横向拖动来「看全一列」——那说明该继续拆行。
    m_table->setHorizontalScrollBarPolicy(Qt::ScrollBarAsNeeded);
}

void MtkFlashPage::refreshTable()
{
    m_updatingTable = true;
    // 🔴 先定列数再填行：`updateRow` 靠 `columnCount() > kColSource` 决定要不要写
    //    「来源」列。原来 applyHeaderLayout() 排在填行**之后**，于是第一次从
    //    单源切到多源时列还是 6，来源列整列空白 —— 表格看着有列头、行里没值。
    //    这个 bug 是 kc-mtk-merge-ui-tests 抓出来的。
    applyHeaderLayout();

    m_table->clearContents();
    m_table->setRowCount(m_rows.size());
    for (int i = 0; i < m_rows.size(); ++i) {
        updateRow(i);
    }
    m_updatingTable = false;

    // 过滤态要跟着新数据重算（否则刷新一次表就把搜索框「忘」了）。
    applyFilter(m_filterEdit ? m_filterEdit->text().trimmed() : QString());
    updateCheckSummary();
    m_infoPartCountValue->setText(QString::number(m_rows.size()));
    updateActionButtons();
}

void MtkFlashPage::updateRow(int index)
{
    if (index < 0 || index >= m_rows.size()) return;
    const Row& row = m_rows.at(index);

    auto* check = new QTableWidgetItem();
    check->setFlags(Qt::ItemIsUserCheckable | Qt::ItemIsEnabled);
    check->setCheckState(row.enabled ? Qt::Checked : Qt::Unchecked);
    m_table->setItem(index, kColCheck, check);

    m_table->setItem(index, kColName, new QTableWidgetItem(row.name));
    m_table->setItem(index, kColAddr, new QTableWidgetItem(formatAddr(row.addr)));
    m_table->setItem(index, kColSize,
                     new QTableWidgetItem(formatSize(static_cast<qint64>(row.size))));
    // 镜像列只显示**文件名**（全路径放 tooltip）：绝对路径动辄六七十个字符，
    // 塞进一列会把「起始地址 / 大小」挤成省略号，而且同一目录下信息全是重复的。
    const QString imageText = row.imagePath.isEmpty()
                                  ? QStringLiteral("未指定")
                                  : QFileInfo(row.imagePath).fileName();
    auto* imageItem = new QTableWidgetItem(imageText);
    if (row.imagePath.isEmpty()) {
        // 取色走主题令牌，不写死 hex —— 写死即深色主题下的一行浅色补丁。
        imageItem->setForeground(ThemeManager::instance().color(ColorToken::TextMuted));
    }
    m_table->setItem(index, kColFile, imageItem);

    QString statusText;
    QColor statusColor;
    if (row.guarded) {
        statusText = QStringLiteral("保护分区");
        statusColor = ThemeManager::instance().color(ColorToken::Warning);
    } else if (!row.isDownload) {
        // 文案要短：这一列是 ResizeToContents，长句会把镜像列挤没。
        statusText = QStringLiteral("不下载");
    } else if (row.fromDevice) {
        statusText = QStringLiteral("可读回");
        statusColor = ThemeManager::instance().color(ColorToken::Success);
    } else if (row.imagePath.isEmpty()) {
        statusText = QStringLiteral("镜像缺失");
        statusColor = ThemeManager::instance().color(ColorToken::Warning);
    } else {
        statusText = QStringLiteral("就绪");
        statusColor = ThemeManager::instance().color(ColorToken::Success);
    }
    auto* status = new QTableWidgetItem(statusText);
    if (statusColor.isValid()) status->setForeground(statusColor);
    m_table->setItem(index, kColStatus, status);

    // 来源列（只在多数据源时存在）
    if (m_table->columnCount() > kColSource) {
        auto* source = new QTableWidgetItem(row.sourceShort);
        source->setForeground(ThemeManager::instance().color(ColorToken::TextMuted));
        m_table->setItem(index, kColSource, source);
    }

    // tooltip 给全貌：行内列宽被截断时这是唯一能看全的地方。
    const QStringList tip{
        row.name,
        QStringLiteral("来源：%1").arg(row.sourceShort.isEmpty() ? QStringLiteral("-")
                                                                : row.sourceShort),
        QStringLiteral("起始地址：%1").arg(formatAddr(row.addr)),
        QStringLiteral("大小：%1（%2 字节）")
            .arg(formatSize(static_cast<qint64>(row.size)))
            .arg(row.size),
        QStringLiteral("region：%1").arg(row.region.isEmpty() ? QStringLiteral("-") : row.region),
        QStringLiteral("存储：%1").arg(kc::mtk::storageTypeName(row.storage)),
        QStringLiteral("镜像：%1").arg(row.imagePath.isEmpty()
                                           ? QStringLiteral("未指定（双击本行可单独选择）")
                                           : QDir::toNativeSeparators(row.imagePath)),
    };
    const QString tipText = tip.join(QLatin1Char('\n'));
    for (int column = 0; column < m_table->columnCount(); ++column) {
        if (QTableWidgetItem* item = m_table->item(index, column)) {
            item->setToolTip(tipText);
        }
    }
}

void MtkFlashPage::updateCheckSummary()
{
    int checked = 0;
    int guarded = 0;
    quint64 bytes = 0;
    for (const Row& row : m_rows) {
        if (!row.enabled) continue;
        ++checked;
        bytes += row.size;
        if (row.guarded) ++guarded;
    }
    QString text;
    if (m_rows.isEmpty()) {
        text = m_connected && m_daReady
                   ? QStringLiteral("尚未载入分区 · 点「读设备分区表」按 LUN 读取，或载入 scatter 文件")
                   : QStringLiteral("尚未载入分区 · 连接设备并引导 DA 后可「读设备分区表」");
    } else {
        text = QStringLiteral("已勾选 %1 / %2 个分区 · 合计 %3")
                   .arg(checked)
                   .arg(m_rows.size())
                   .arg(formatSize(static_cast<qint64>(bytes)));
        if (guarded > 0) text += QStringLiteral(" · 其中 %1 个保护分区").arg(guarded);
    }
    m_checkedCountLabel->setText(text);
}

// ─────────────────────────────────────────────────────────────────────────────
//  格式化 / 路径
// ─────────────────────────────────────────────────────────────────────────────
QString MtkFlashPage::formatSize(qint64 bytes) const
{
    if (bytes < 1024) return QStringLiteral("%1 B").arg(bytes);
    if (bytes < 1024 * 1024) return QStringLiteral("%1 KB").arg(bytes / 1024.0, 0, 'f', 1);
    if (bytes < 1024LL * 1024 * 1024) {
        return QStringLiteral("%1 MB").arg(bytes / 1024.0 / 1024.0, 0, 'f', 1);
    }
    return QStringLiteral("%1 GB").arg(bytes / 1024.0 / 1024.0 / 1024.0, 0, 'f', 2);
}

QString MtkFlashPage::formatAddr(quint64 addr) const
{
    // 1024 字节一档（十六进制的 0x400）对齐显示：MTK 的 physical_start_addr
    // 全是这个粒度，补到 10 位只会让「起始地址」列无谓变宽。
    // 小于 4 GiB 用 8 位，否则 16 位，两边都够读又不留一长串前导 0。
    return QStringLiteral("0x%1").arg(addr, addr > 0xFFFFFFFFULL ? 16 : 8, 16,
                                      QLatin1Char('0'));
}

kc::mtk::StorageType MtkFlashPage::selectedStorage() const
{
    return static_cast<kc::mtk::StorageType>(m_storageCombo->currentData().toInt());
}

QString MtkFlashPage::regionForLun(kc::mtk::StorageType storage, quint32 lun) const
{
    if (storage == kc::mtk::StorageType::Ufs) {
        switch (lun) {
        case 1: return QStringLiteral("UFS_LU1");
        case 2: return QStringLiteral("UFS_LU2");
        case 3: return QStringLiteral("UFS_LU3");
        default: return QStringLiteral("UFS_LU0");
        }
    }
    if (storage == kc::mtk::StorageType::Sdmmc) return QStringLiteral("SDMMC_USER");
    switch (lun) {
    case 1: return QStringLiteral("EMMC_BOOT_1");
    case 2: return QStringLiteral("EMMC_BOOT_2");
    case 3: return QStringLiteral("EMMC_RPMB");
    case 4: return QStringLiteral("EMMC_GP1");
    case 5: return QStringLiteral("EMMC_GP2");
    case 6: return QStringLiteral("EMMC_GP3");
    case 7: return QStringLiteral("EMMC_GP4");
    default: return QStringLiteral("EMMC_USER");
    }
}

QString MtkFlashPage::readbackDirectory() const
{
    if (!m_imageDir.isEmpty()) return m_imageDir;
    if (!m_scatterPath.isEmpty()) {
        return QDir(QFileInfo(m_scatterPath).absolutePath())
            .absoluteFilePath(QStringLiteral("readback"));
    }
    return QDir(QDir::homePath()).absoluteFilePath(QStringLiteral("KunClient-MTK-readback"));
}

void MtkFlashPage::setInfoReadbackPath(const QString& path)
{
    // 唯一出口：所有调用方都不许再直接 setText 读回目录，否则 elide 真值表会裂开。
    m_infoReadbackFullText = QDir::toNativeSeparators(path);
    updateInfoReadbackElide();
}

void MtkFlashPage::updateInfoReadbackElide()
{
    if (!m_infoReadbackValue) return;
    if (m_infoReadbackFullText.isEmpty()) {
        m_infoReadbackValue->setText(QStringLiteral("-"));
        m_infoReadbackValue->setToolTip(QString());
        return;
    }
    // 按 label 当前可用宽 ElideMiddle 收口；width() 未 polish 时给 80px 兜底，
    // 之后每次 resize / 列宽变化（eventFilter 跟住）都会重新算。
    const int available = qMax(80, m_infoReadbackValue->width() - 2);
    m_infoReadbackValue->setText(
        QFontMetrics(m_infoReadbackValue->font())
            .elidedText(m_infoReadbackFullText, Qt::ElideMiddle, available));
    m_infoReadbackValue->setToolTip(m_infoReadbackFullText);
}

void MtkFlashPage::resizeEvent(QResizeEvent* event)
{
    BasePage::resizeEvent(event);
    updateInfoReadbackElide();
}

bool MtkFlashPage::eventFilter(QObject* watched, QEvent* event)
{
    // 读回目录这一格随 splitter 拖动变宽/变窄（页面本身不 resize）——
    // 跟住 label 的 Resize 事件实时重算 elide，避免「拖完还是旧省略号」。
    if (watched == m_infoReadbackValue && event && event->type() == QEvent::Resize)
        updateInfoReadbackElide();
    return BasePage::eventFilter(watched, event);
}

bool MtkFlashPage::rowsAreDeviceGpt() const
{
    for (const Row& row : m_rows) {
        if (row.fromDevice) return true;
    }
    return false;
}

// ─────────────────────────────────────────────────────────────────────────────
//  分区表数据源：scatter
// ─────────────────────────────────────────────────────────────────────────────
void MtkFlashPage::pickScatterFile()
{
    const QString path = QFileDialog::getOpenFileName(
        this, QStringLiteral("选择 scatter 文件"), m_scatterPath,
        QStringLiteral("MTK scatter (*.txt *.xml);;所有文件 (*.*)"));
    if (path.isEmpty()) return;
    loadScatterFile(path);
}

void MtkFlashPage::reparseScatter()
{
    if (m_scatterPath.isEmpty()) return;
    loadScatterFile(m_scatterPath);
}

void MtkFlashPage::setDaFile(const QString& path)
{
    const QString previous = m_daPath;
    m_daPath = path;
    m_daEdit->setText(QDir::toNativeSeparators(path));

    // 🔴 换了 DA 文件就必须认为「DA 未就绪」：worker 里已引导的是**旧** DA，
    //    而界面上还挂着「已就绪」，用户以为新 DA 生效了（审计 P1-12）。
    if (previous != path && m_daReady) {
        m_daReady = false;
        m_infoDaValue->setText(QStringLiteral("未引导"));
        logWarning(QStringLiteral("DA 文件已更换 · 需要重新引导（点「引导 DA」）"));
        if (m_connected) {
            m_stateBanner->setText(QStringLiteral("DA 文件已更换 · 点「引导 DA」重新引导"));
        }
    }

    if (!path.isEmpty()) {
        logInfo(QStringLiteral("已选择 DA 文件：%1").arg(QDir::toNativeSeparators(path)));
    }
    updateActionButtons();
}

void MtkFlashPage::loadScatterFile(const QString& path)
{
    const kc::mtk::ScatterInfo info = kc::mtk::ScatterParser::parseFile(path);
    if (!info.valid) {
        const QString message = info.errorMessage.isEmpty()
                                    ? QStringLiteral("scatter 解析失败")
                                    : info.errorMessage;
        error(message);
        logError(QStringLiteral("scatter 解析失败：%1（%2）")
                     .arg(QDir::toNativeSeparators(path), message));
        return;
    }

    m_scatterPath = path;
    m_scatterEdit->setText(QDir::toNativeSeparators(path));

    // scatter 是独立数据源（key = "scatter"）：重新载入只替换它自己那一组，
    // 不会把已经从设备读出来的 LUN 表冲掉 —— 反过来也一样。
    // 两者语义不同（scatter 是「要写什么」，GPT 是「盘上有什么」），
    // 所以在表里靠「来源」列区分，不做合并去重。
    dropSource(QStringLiteral("scatter"));

    const QString shortLabel = QStringLiteral("scatter");
    const QString fullLabel = QFileInfo(path).fileName();
    m_sources.append({ QStringLiteral("scatter"), shortLabel, fullLabel });

    QVector<Row> newRows;
    newRows.reserve(info.partitions.size());
    for (const kc::mtk::ScatterPartition& part : info.partitions) {
        Row row;
        row.name = part.name;
        row.addr = part.startAddress;
        row.size = part.size;
        row.region = part.region;
        row.storage = part.storage == kc::mtk::StorageType::None ? info.storage : part.storage;
        // 🔴 `file_name: NONE` 是 scatter 的标准写法，意思是「这个分区没有镜像」。
        //    ScatterParser 会把它当成真文件名拼成 "<目录>\NONE"，于是：
        //    ①「镜像缺失」永远不触发（路径非空）；② 表格里显示一串假路径；
        //    ③ 用户勾上它点写入，引擎才报「无法读取镜像」。这里就地清掉。
        const QString rawName = part.fileName.trimmed();
        const bool noImage = rawName.isEmpty()
                          || rawName.compare(QStringLiteral("NONE"), Qt::CaseInsensitive) == 0
                          || rawName == QLatin1String("-");
        row.imagePath = noImage ? QString() : part.absoluteFilePath;
        row.fromDevice = false;
        row.isDownload = part.isDownload;
        row.guarded = isProtectedPartition(info, part);
        if (!row.guarded && isCriticalPartitionName(part.name)) row.guarded = true;
        // 「保护分区」复选框（2026-11-04）：勾上才把这些分区标成受保护（默认勾）。
        // 取消勾选 = 允许对校准 / NV 类分区动手（高级用户救砖时会需要）。
        if (m_protectPartitionsCheck && !m_protectPartitionsCheck->isChecked())
            row.guarded = false;
        row.enabled = part.isDownload && !noImage;
        row.sourceKey = QStringLiteral("scatter");
        row.sourceShort = shortLabel;
        newRows.append(row);
    }
    m_rows += newRows;

    if (!info.chipName.isEmpty()) m_chipValue->setText(info.chipName);
    // scatter 自带的 storage 以它为准 → 回填到设备读数行的下拉框（原来那个
    // 单独的「存储:」读数标签已去掉，与下拉框语义重复）。
    if (m_storageCombo) {
        const int index = m_storageCombo->findData(static_cast<int>(info.storage));
        if (index >= 0 && index != m_storageCombo->currentIndex()) {
            const QSignalBlocker blocker(m_storageCombo);
            m_storageCombo->setCurrentIndex(index);
        }
    }

    int downloadCount = 0;
    int missingCount = 0;
    for (const Row& row : newRows) {
        if (row.isDownload) ++downloadCount;
        if (row.isDownload && row.imagePath.isEmpty()) ++missingCount;
    }

    // 兜底：scatter 里 file_name 写法与磁盘不一致时，按分区名在目录里再找一遍。
    if (missingCount > 0) autoMatchImages();

    rebuildSourceCombo();
    refreshTable();

    int stillMissing = 0;
    for (const Row& row : newRows) {
        if (row.isDownload && row.imagePath.isEmpty()) ++stillMissing;
    }
    logSuccess(QStringLiteral("scatter 解析成功：%1（%2 个分区，%3 个标记下载，%4 个镜像缺失）")
                   .arg(info.chipName.isEmpty() ? QStringLiteral("未知芯片") : info.chipName)
                   .arg(m_rows.size())
                   .arg(downloadCount)
                   .arg(stillMissing));
    for (const QString& warning : info.warnings) logWarning(warning);
    if (!info.protectedParts.isEmpty()) {
        logWarning(QStringLiteral("保护分区（写入前会二次确认）：%1")
                       .arg(info.protectedParts.join(QStringLiteral(", "))));
    }
    m_infoSourceValue->setText(QStringLiteral("scatter"));
    setInfoReadbackPath(readbackDirectory());
    success(QStringLiteral("已加载 scatter：%1 个分区").arg(m_rows.size()));
    updateActionButtons();
}

void MtkFlashPage::autoMatchImages()
{
    if (m_rows.isEmpty()) return;

    // 候选目录：用户选的镜像目录 → scatter 同目录 → 它们的 IMAGES 子目录。
    QStringList dirs;
    if (!m_imageDir.isEmpty()) dirs << m_imageDir;
    if (!m_scatterPath.isEmpty()) dirs << QFileInfo(m_scatterPath).absolutePath();
    QStringList expanded;
    for (const QString& dir : dirs) {
        if (dir.isEmpty()) continue;
        if (!expanded.contains(dir)) expanded << dir;
        const QString images = QDir(dir).absoluteFilePath(QStringLiteral("IMAGES"));
        if (!expanded.contains(images)) expanded << images;
    }
    if (expanded.isEmpty()) return;

    static const QStringList kSuffixes{ QString(), QStringLiteral(".img"),
                                        QStringLiteral(".bin"), QStringLiteral(".mbn"),
                                        QStringLiteral(".dtb") };
    int matched = 0;
    for (Row& row : m_rows) {
        if (!row.imagePath.isEmpty() && QFileInfo::exists(row.imagePath)) continue;
        bool hit = false;
        for (const QString& dir : expanded) {
            for (const QString& suffix : kSuffixes) {
                const QString candidate = QDir(dir).absoluteFilePath(row.name + suffix);
                if (!QFileInfo::exists(candidate)) continue;
                row.imagePath = candidate;
                ++matched;
                hit = true;
                break;
            }
            if (hit) break;
        }
    }
    if (matched > 0) {
        refreshTable();
        logInfo(QStringLiteral("镜像目录匹配：%1 个文件就位").arg(matched));
    }
}

void MtkFlashPage::pickImageFor(int tableRow)
{
    if (tableRow < 0 || tableRow >= m_rows.size()) return;
    Row& row = m_rows[tableRow];

    QString startDir = m_imageDir;
    if (startDir.isEmpty() && !m_scatterPath.isEmpty()) {
        startDir = QFileInfo(m_scatterPath).absolutePath();
    }
    const QString path = QFileDialog::getOpenFileName(
        this, QStringLiteral("为 %1 选择镜像").arg(row.name), startDir,
        QStringLiteral("镜像文件 (*.img *.bin *.mbn *.dtb);;所有文件 (*.*)"));
    if (path.isEmpty()) return;

    row.imagePath = path;
    m_updatingTable = true;
    updateRow(tableRow);
    m_updatingTable = false;
    logInfo(QStringLiteral("%1 镜像指定：%2")
                .arg(row.name, QDir::toNativeSeparators(path)));
    updateCheckSummary();
    updateActionButtons();
}

// ─────────────────────────────────────────────────────────────────────────────
//  分区表数据源：设备 GPT
// ─────────────────────────────────────────────────────────────────────────────
void MtkFlashPage::readDeviceGpt()
{
    if (m_busy) return;
    if (!ensureLicensed(QStringLiteral("mtk.read_gpt"))) return;
    if (!m_connected) {
        error(QStringLiteral("请先连接设备"));
        return;
    }
    if (!m_daReady) {
        error(QStringLiteral("DA 尚未就绪：先选 DA 文件并点「引导 DA」"));
        return;
    }
    // 单 LUN 读：确保批量队列是停的（否则 gptRead 回调会以为还在批量模式，
    // 继续去取队列里的下一个 LUN）。
    m_batchReadingLuns = false;
    m_lunQueue.clear();
    ensureWorker();
    setBusy(true);
    m_stateBanner->setText(QStringLiteral("正在读取 LUN %1 的分区表…").arg(m_currentLun));
    logInfo(QStringLiteral("读取设备分区表：存储 %1 / LUN %2 / 扇区 %3 B")
                .arg(kc::mtk::storageTypeName(selectedStorage()))
                .arg(m_currentLun)
                .arg(m_gptSectorSize));
    // 🔴 用 invokeMethod 的**返回值**兜底：字符串反射调用一旦因为签名改名 /
    //    参数类型不匹配而失败，它是「静默失败」的（只在 stderr 打一行警告），
    //    而上面已经把 setBusy(true) 打出去了 —— 结果就是界面上所有按钮永久
    //    变灰、又没有任何报错（审计 2026-11-03 P0-2 的同型问题）。
    const bool dispatched = QMetaObject::invokeMethod(
        m_worker, "readGpt", Qt::QueuedConnection,
        Q_ARG(quint32, m_currentLun), Q_ARG(quint32, m_gptSectorSize),
        Q_ARG(quint32, static_cast<quint32>(selectedStorage())));
    if (!dispatched) {
        setBusy(false);
        const QString text = QStringLiteral("内部错误：读取分区表的调用没能派发（引擎接口不匹配）");
        error(text);
        logError(text);
        m_stateBanner->setText(text);
    }
}

void MtkFlashPage::applyGptData(quint32 lun, quint32 sectorSize, const QByteArray& data,
                                const QString& message)
{
    QVector<swt::edl::PartitionInfo> partitions;
    QString parseError;
    const kc::mtk::StorageType storage = selectedStorage();

    // GPT 的扇区大小跟存储类型走（eMMC 512 / UFS 常见 4096），但固件不保证。
    // 先按下拉当前值解析，失败就换另一档再试 —— 报错只报最后一次。
    quint32 usedSector = sectorSize > 0 ? sectorSize : m_gptSectorSize;
    bool parsed = swt::edl::GptParser::parse(data, usedSector, lun, &partitions, &parseError);
    if (!parsed) {
        usedSector = (usedSector == 512) ? 4096 : 512;
        parsed = swt::edl::GptParser::parse(data, usedSector, lun, &partitions, &parseError);
    }

    if (!parsed) {
        const QString text = QStringLiteral("LUN %1 读不到分区表：%2").arg(lun).arg(parseError);
        error(text);
        logError(text);
        m_stateBanner->setText(QStringLiteral("LUN %1 没有读到分区表").arg(lun));
        return;
    }
    m_gptSectorSize = usedSector;
    // 深度功能：保留 LBA0 起的原始块，供 GPT 备份 / 重建用。
    m_gptRawByLun.insert(lun, data);

    // 🔴 合并而非替换：UFS 通常有 6 个 LUN，用户会一个个读。
    //    旧实现 `m_rows.clear()` 一读新 LUN 就把上一张表冲掉，等于只能看一个 LUN。
    //    现在按 sourceKey（"gpt:<LUN>"）只替换**这个 LUN 自己**那一组，
    //    别的 LUN / scatter 的行原样保留。
    const QString key = gptSourceKey(lun);
    dropSource(key);

    const QString shortLabel = QStringLiteral("LUN%1").arg(lun);
    const QString fullLabel = QStringLiteral("LUN %1 · %2 · %3B 扇区")
                                  .arg(lun)
                                  .arg(kc::mtk::storageTypeName(storage))
                                  .arg(usedSector);
    m_sources.append({ key, shortLabel, fullLabel });

    // 这些行「盘上真实存在」，勾上就能读回。
    // 写入仍需要用户指定镜像（读出来的表不知道要写什么）。
    QVector<Row> newRows;
    newRows.reserve(partitions.size());
    const QString region = regionForLun(storage, lun);
    for (const swt::edl::PartitionInfo& part : partitions) {
        Row row;
        row.name = part.name;
        row.addr = part.firstLba * static_cast<quint64>(usedSector);
        row.size = part.sectorCount() * static_cast<quint64>(usedSector);
        row.region = region;
        row.storage = storage;
        row.fromDevice = true;
        row.isDownload = true;
        row.guarded = isCriticalPartitionName(part.name);
        if (m_protectPartitionsCheck && !m_protectPartitionsCheck->isChecked())
            row.guarded = false;
        // 🔴 设备读出来的表默认**不勾**：一进来全勾着，误点「擦除」就是整盘。
        row.enabled = false;
        row.sourceKey = key;
        row.sourceShort = shortLabel;
        newRows.append(row);
    }
    m_rows += newRows;

    autoMatchImages();
    rebuildSourceCombo();
    refreshTable();
    setInfoReadbackPath(readbackDirectory());
    m_stateBanner->setText(QStringLiteral("LUN %1：%2 个分区（%3 字节扇区）· 表内共 %4 个")
                               .arg(lun)
                               .arg(newRows.size())
                               .arg(usedSector)
                               .arg(m_rows.size()));
    logSuccess(QStringLiteral("LUN %1 分区表读取成功：%2 个分区（扇区 %3 B）")
                   .arg(lun)
                   .arg(newRows.size())
                   .arg(usedSector));
    if (!message.isEmpty()) logWarning(message);
}

void MtkFlashPage::readAllLuns()
{
    if (m_busy) return;
    if (!ensureLicensed(QStringLiteral("mtk.read_all_luns"))) return;
    if (!m_connected || !m_daReady) {
        error(QStringLiteral("请先连接设备并引导 DA"));
        return;
    }
    const kc::mtk::StorageType storage = selectedStorage();
    const int count = lunCountFor(storage);
    if (count <= 1) {
        // eMMC / SD 之外的存储只有 LU0，没有可批量读的。
        readDeviceGpt();
        return;
    }
    m_lunQueue.clear();
    for (int lun = 0; lun < count; ++lun) m_lunQueue.append(static_cast<quint32>(lun));
    m_batchReadingLuns = true;
    m_batchLunTotal = m_lunQueue.size();
    m_batchLunDone = 0;
    logInfo(QStringLiteral("批量读取：%1 的 %2 个 LUN 分区表（读不到的 LUN 会跳过）")
                .arg(kc::mtk::storageTypeName(storage))
                .arg(m_batchLunTotal));
    readNextLunInQueue();
}

void MtkFlashPage::readNextLunInQueue()
{
    if (m_lunQueue.isEmpty()) {
        m_batchReadingLuns = false;
        setBusy(false);
        m_stateBanner->setText(QStringLiteral("批量读取完成 · 表内共 %1 个分区").arg(m_rows.size()));
        logSuccess(QStringLiteral("批量读取完成：%1 个 LUN，共 %2 个分区")
                       .arg(m_batchLunTotal)
                       .arg(m_rows.size()));
        return;
    }
    const quint32 lun = m_lunQueue.takeFirst();
    ++m_batchLunDone;
    ensureWorker();
    setBusy(true);
    m_stateBanner->setText(QStringLiteral("正在读取 LUN %1（%2/%3）…")
                               .arg(lun)
                               .arg(m_batchLunDone)
                               .arg(m_batchLunTotal));
    const bool dispatched = QMetaObject::invokeMethod(
        m_worker, "readGpt", Qt::QueuedConnection,
        Q_ARG(quint32, lun), Q_ARG(quint32, m_gptSectorSize),
        Q_ARG(quint32, static_cast<quint32>(selectedStorage())));
    if (!dispatched) {
        m_lunQueue.clear();
        m_batchReadingLuns = false;
        setBusy(false);
        const QString text = QStringLiteral("内部错误：读取分区表的调用没能派发（引擎接口不匹配）");
        error(text);
        logError(text);
        m_stateBanner->setText(text);
    }
}

void MtkFlashPage::dropSource(const QString& key)
{
    for (int i = m_rows.size() - 1; i >= 0; --i) {
        if (m_rows.at(i).sourceKey == key) m_rows.remove(i);
    }
    for (int i = m_sources.size() - 1; i >= 0; --i) {
        if (m_sources.at(i).key == key) m_sources.remove(i);
    }
}

void MtkFlashPage::pruneSources()
{
    // 数据源条目只保留「至少还有一行」的，否则来源下拉里会留一堆空组。
    for (int i = m_sources.size() - 1; i >= 0; --i) {
        const QString key = m_sources.at(i).key;
        bool hasRow = false;
        for (const Row& row : m_rows) {
            if (row.sourceKey == key) { hasRow = true; break; }
        }
        if (!hasRow) m_sources.remove(i);
    }
}

void MtkFlashPage::rebuildSourceCombo()
{
    if (!m_sourceCombo) return;
    const QString keep = m_sourceCombo->currentData().toString();
    {
        const QSignalBlocker blocker(m_sourceCombo);
        m_sourceCombo->clear();
        m_sourceCombo->addItem(QStringLiteral("全部来源"), QString());
        for (const SourceEntry& entry : m_sources) {
            m_sourceCombo->addItem(QStringLiteral("%1 · %2").arg(entry.shortLabel, entry.fullLabel),
                                   entry.key);
        }
        // 尽量恢复到之前选的来源；那个来源没了就退回「全部」。
        int restore = 0;
        for (int i = 0; i < m_sourceCombo->count(); ++i) {
            if (m_sourceCombo->itemData(i).toString() == keep) { restore = i; break; }
        }
        m_sourceCombo->setCurrentIndex(restore);
    }
    // 数据源下拉只在有 2 个以上来源时才值得显示。
    m_sourceCombo->setVisible(m_sources.size() > 1);
}

void MtkFlashPage::injectGptForProbe(quint32 lun, quint32 sectorSize, const QByteArray& data,
                                     quint32 storageType)
{
    // 探针专用：和真机回调走**同一条** applyGptData，不另开一条渲染路径 ——
    // 否则截出来的图证明不了真实链路。
    runOnUi([this, lun, sectorSize, data, storageType] {
        const QSignalBlocker storageBlocker(m_storageCombo);
        const int index = m_storageCombo->findData(static_cast<int>(storageType));
        if (index >= 0) m_storageCombo->setCurrentIndex(index);
        applyGptData(lun, sectorSize, data, QString());
    });
}

void MtkFlashPage::clearRows(const QString& reason)
{
    m_rows.clear();
    m_sources.clear();
    m_updatingTable = true;
    m_table->clearContents();
    m_table->setRowCount(0);
    m_updatingTable = false;
    rebuildSourceCombo();
    applyHeaderLayout();
    updateCheckSummary();
    m_infoPartCountValue->setText(QStringLiteral("0"));
    m_infoSourceValue->setText(reason.isEmpty() ? QStringLiteral("空") : reason);
    updateActionButtons();
}

// ─────────────────────────────────────────────────────────────────────────────
//  DA
// ─────────────────────────────────────────────────────────────────────────────
void MtkFlashPage::pickDaFile()
{
    const QString startDir =
        m_scatterPath.isEmpty() ? QString() : QFileInfo(m_scatterPath).absolutePath();
    const QString path = QFileDialog::getOpenFileName(
        this, QStringLiteral("选择 DA 文件"), startDir,
        QStringLiteral("MTK DA (*.bin);;所有文件 (*.*)"));
    if (path.isEmpty()) return;
    setDaFile(path);
}

QString MtkFlashPage::preloaderPath() const
{
    for (const Row& row : m_rows) {
        if (row.name.compare(QStringLiteral("preloader"), Qt::CaseInsensitive) != 0) continue;
        return row.imagePath;
    }
    return QString();
}

void MtkFlashPage::bootDaNow()
{
    if (m_busy) return;
    if (!ensureLicensed(QStringLiteral("mtk.boot_da"))) return;
    if (!m_connected) {
        error(QStringLiteral("请先连接设备（BROM 会话建立后才能引导 DA）"));
        return;
    }
    if (m_daPath.isEmpty()) {
        error(QStringLiteral("请先选择 DA 文件（MTK_AllInOne_DA.bin）"));
        return;
    }
    ensureWorker();
    // 先把实验开关注入 worker 队列（同队列 FIFO ⇒ 必在 bootDa 之前执行）
    QMetaObject::invokeMethod(m_worker, "setExperimentalXmlDa", Qt::QueuedConnection,
                              Q_ARG(bool, m_experimentalXmlDaCheck
                                        && m_experimentalXmlDaCheck->isChecked()));
    m_daReady = false;
    setBusy(true);
    m_stateBanner->setText(QStringLiteral("正在引导 DA…"));
    logInfo(QStringLiteral("开始引导 DA：%1").arg(QDir::toNativeSeparators(m_daPath)));
    const bool dispatched = QMetaObject::invokeMethod(
        m_worker, "bootDa", Qt::QueuedConnection,
        Q_ARG(QString, m_daPath), Q_ARG(QString, preloaderPath()));
    if (!dispatched) {
        setBusy(false);
        const QString text = QStringLiteral("内部错误：引导 DA 的调用没能派发（引擎接口不匹配）");
        error(text);
        logError(text);
        m_stateBanner->setText(text);
    }
}

// ─────────────────────────────────────────────────────────────────────────────
//  设备流程（worker 线程）
// ─────────────────────────────────────────────────────────────────────────────
void MtkFlashPage::ensureWorker()
{
    if (m_worker) return;

    qRegisterMetaType<QVector<kc::mtk::MtkJob>>("QVector<kc::mtk::MtkJob>");

    m_workerThread = new QThread(this);
    m_workerThread->setObjectName(QStringLiteral("mtk-worker"));
    m_worker = new kc::mtk::MtkWorker();
    m_worker->moveToThread(m_workerThread);

    connect(m_worker, &kc::mtk::MtkWorker::logLine, this,
            [this](const QString& level, const QString& message) {
                if (level == QStringLiteral("error")) logError(message);
                else if (level == QStringLiteral("warning")) logWarning(message);
                else if (level == QStringLiteral("success")) logSuccess(message);
                else logInfo(message);
            });

    connect(m_worker, &kc::mtk::MtkWorker::rowStatus, this, [this](int row, const QString& text) {
        if (QTableWidgetItem* item = m_table->item(row, kColStatus)) item->setText(text);
    });

    connect(m_worker, &kc::mtk::MtkWorker::progressChanged, this,
            [this](qint64 done, qint64 total) { setProgress(done, total); });

    connect(m_worker, &kc::mtk::MtkWorker::connectionResult, this,
            [this](bool ok, uint16_t hwCode, const QString& comPort, const QString& message) {
                // 🔴 成功和失败都必须复位忙碌态 —— 旧版成功分支没复位，
                //    直接导致「连上之后什么都点不动」。
                if (ok) {
                    m_connected = true;
                    m_hwCode = hwCode;
                    m_connectedComPort = comPort;
                    applyDeviceReading(m_deviceStageName, comPort, hwCode);
                    success(QStringLiteral("MTK 设备已连接（%1）").arg(comPort));
                    if (m_daPath.isEmpty()) {
                        setBusy(false);
                        m_stateBanner->setText(
                            QStringLiteral("BROM 已连接 · 请选择 DA 文件后点「引导 DA」"));
                    } else {
                        // DA 引导紧接着开始；busy 保持到 daResult 回来。
                        m_stateBanner->setText(QStringLiteral("BROM 已连接 · 正在引导 DA…"));
                    }
                } else {
                    m_daReady = false;
                    m_connected = false;
                    m_connectedComPort.clear();
                    m_deviceValue->setText(QStringLiteral("未连接"));
                    m_hwCodeValue->setText(QStringLiteral("-"));
                    const QString text = message.isEmpty() ? QStringLiteral("连接失败") : message;
                    setBusy(false);
                    error(text);
                    logError(text);
                    m_stateBanner->setText(QStringLiteral("连接失败：%1").arg(text));
                }
                updateActionButtons();
            });

    connect(m_worker, &kc::mtk::MtkWorker::daResult, this, [this](bool ok, const QString& message) {
        // 同上：DA 结束必须复位忙碌态。
        setBusy(false);
        m_daReady = ok;
        m_infoDaValue->setText(ok ? QStringLiteral("已就绪") : QStringLiteral("未引导"));
        if (ok) {
            success(QStringLiteral("DA 已就绪，可以读取 / 写入"));
            m_stateBanner->setText(QStringLiteral("DA 已就绪 · 可以读分区表 / 写入 / 读回"));
            if (m_rows.isEmpty()) {
                logInfo(QStringLiteral("提示：点「读设备分区表」按 LUN 读取分区表，即可自由读写"));
            }
        } else {
            const QString text = message.isEmpty() ? QStringLiteral("DA 引导失败") : message;
            error(text);
            logError(text);
            m_stateBanner->setText(QStringLiteral("DA 引导失败：%1").arg(text));
        }
        updateActionButtons();
    });

    connect(m_worker, &kc::mtk::MtkWorker::jobsFinished, this, [this](bool ok, const QString& message) {
        // 校验链路自己发起的那批 readJobs 先分流走，不让它干扰正常的任务收尾
        // （否则校验每读回一个分区都会弹一次通知、并把 busy 复位掉）。
        if (m_verifyInFlight) {
            handleVerifyJobFinished(ok, message);
            return;
        }

        // 深度备份：读回作业完成后在这里落 manifest.json。
        if (!m_pendingBackupDir.isEmpty()) {
            const QString directory = m_pendingBackupDir;
            m_pendingBackupDir.clear();
            setBusy(false);
            if (ok) {
                finalizeDeepBackup(directory);
            } else {
                const QString text = message.isEmpty() ? QStringLiteral("分区读回失败") : message;
                error(text);
                logError(text);
                m_stateBanner->setText(text);
            }
            updateActionButtons();
            return;
        }

        // 先摘掉「这次是写入」的标记。
        const bool wasWrite = m_lastJobWasWrite;
        m_lastJobWasWrite = false;

        setBusy(false);
        if (ok) {
            success(message);
            // 「刷机年度报告」的数据源：MTK 写入成功也落一条（EDL 页有同样口径；
            // 只记写入类，读回/校验/擦除这些过程不进历史）。
            if (wasWrite) {
                kc::diag::FlashRecord rec;
                rec.time = QDateTime::currentDateTime();
                rec.operation = QStringLiteral("写入");
                rec.device = m_connectedComPort.isEmpty()
                    ? QStringLiteral("MTK 设备")
                    : QStringLiteral("MTK · %1 · %2").arg(m_deviceStageName, m_connectedComPort);
                rec.package = QStringLiteral("MTK 线刷");
                rec.success = true;
                rec.message = message;
                rec.durationMs = 0;
                kc::diag::FlashHistory::instance().append(rec);
                kc::ui::celebrateFlashSuccess(this->window());
            }
            m_taskProgressBar->setValue(1000);
            m_totalProgressBar->setValue(1000);
            m_taskProgressText->setText(QStringLiteral("当前任务  100.0%"));
            m_totalProgressText->setText(QStringLiteral("总体进度  100.0%"));
            m_stateBanner->setText(message);

            // 「写入后校验」（2026-11-05 接通）：只在**写入成功**后触发，
            // 读回 / 擦除没有「源与设备是否一致」这回事。
            // 注意顺序：先校验，再考虑自动重启 —— 重启会断开会话，校验就做不了了。
            if (wasWrite && m_verifyCheck && m_verifyCheck->isChecked()) {
                startWriteVerify();
                updateActionButtons();
                return;   // 校验接管 busy 状态，自动重启留到校验结束后再看
            }

            // 「自动重启」复选框（2026-11-04 与 EDL 页对齐补上）：
            // 写入 / 读回 / 擦除成功后按用户勾选自动让设备退出 DA 回系统。
            // 延迟一拍再发，让最后一批日志先刷到界面上。
            if (m_autoRebootCheck && m_autoRebootCheck->isChecked() && m_connected) {
                logInfo(QStringLiteral("已勾选「自动重启」：任务完成后让设备重启回系统。"));
                QTimer::singleShot(300, this, [this] {
                    if (m_connected && !m_busy) rebootToSystem();
                });
            }
        } else {
            const QString text = message.isEmpty() ? QStringLiteral("操作中止") : message;
            // 失败也落一条（success=false）：年度报告的成功率要吃到失败样本。
            if (wasWrite) {
                kc::diag::FlashRecord rec;
                rec.time = QDateTime::currentDateTime();
                rec.operation = QStringLiteral("写入");
                rec.device = m_connectedComPort.isEmpty()
                    ? QStringLiteral("MTK 设备")
                    : QStringLiteral("MTK · %1 · %2").arg(m_deviceStageName, m_connectedComPort);
                rec.package = QStringLiteral("MTK 线刷");
                rec.success = false;
                rec.message = text;
                rec.durationMs = 0;
                kc::diag::FlashHistory::instance().append(rec);
            }
            error(text);
            m_stateBanner->setText(text);
        }
        updateActionButtons();
    });

    connect(m_worker, &kc::mtk::MtkWorker::gptRead, this,
            [this](bool ok, quint32 lun, quint32 sectorSize, const QByteArray& data,
                   const QString& message) {
                if (ok) {
                    applyGptData(lun, sectorSize, data, message);
                } else {
                    // 批量读的时候单个 LUN 失败是**常态**（有的 LUN 本来就没有 GPT，
                    // 比如 eMMC 的 RPMB、UFS 的 BOOT1）。这里只记一条警告，
                    // 让队列继续往下走 —— 绝不能因为一个 LUN 就把整批打断。
                    const QString text = message.isEmpty() ? QStringLiteral("读取分区表失败") : message;
                    if (m_batchReadingLuns) {
                        logWarning(QStringLiteral("LUN %1 跳过：%2").arg(lun).arg(text));
                    } else {
                        error(text);
                        logError(text);
                        m_stateBanner->setText(text);
                    }
                }
                // 接力：队列还有 LUN 就继续（readNextLunInQueue 自己管 busy），
                // 否则这就是最后一站，收尾。
                if (m_batchReadingLuns) {
                    readNextLunInQueue();
                } else {
                    setBusy(false);
                    updateActionButtons();
                }
            });

    m_workerThread->start();
}

void MtkFlashPage::stopWorker()
{
    if (!m_workerThread) {
        m_worker = nullptr;
        return;
    }
    if (m_worker) m_worker->requestCancel(); // 先请求取消，长循环每块都会看这个标志
    if (m_workerThread->isRunning() && m_worker) {
        // closeSession 必须在 worker 线程执行（那里创建了 QSerialPort）。
        // ⚠️ BlockingQueuedConnection 在 worker 正卡在一次长读（DA 引导最多几分钟）
        //    时会一直阻塞 UI —— 这是既有取舍：宁可关窗时等，也不要跨线程删对象。
        QMetaObject::invokeMethod(m_worker, "closeSession", Qt::BlockingQueuedConnection);
        m_workerThread->quit();
    }
    // 🔴 旧实现无视 wait(5000) 的返回值就 delete worker + QThread：
    //    线程还在跑（DA 引导期间属正常）时删掉 QThread = 析构一个正在运行的
    //    线程对象，Qt 直接 abort（"QThread: Destroyed while thread is still
    //    running"），表现是「刷机中途关窗口就崩」（审计 P1-9）。
    if (m_workerThread->isRunning() && !m_workerThread->wait(20000)) {
        // 还停不下来：把线程和它里面的 worker **交出去**，让 Qt 在事件循环
        // 收尾时自己 destroy。绝不 delete 一个可能仍在运行的 QThread。
        logWarning(QStringLiteral("MTK 工作线程未能在 20s 内退出，已交由 Qt 收尾"));
        m_workerThread->setParent(nullptr);
        connect(m_workerThread, &QThread::finished, m_workerThread, &QObject::deleteLater);
        if (m_worker) {
            m_worker->disconnect(this);
            connect(m_workerThread, &QThread::finished, m_worker, &QObject::deleteLater);
        }
        m_workerThread = nullptr;
        m_worker = nullptr;
        return;
    }
    delete m_worker;
    m_worker = nullptr;
    delete m_workerThread;
    m_workerThread = nullptr;
}

void MtkFlashPage::scanDevicesOnly()
{
    if (m_connected) return;   // 已连接时别去抢端口 / 抖读数
    QPointer<MtkFlashPage> guard(this);
    runPooled([this, guard] {
        const QVector<kc::mtk::MtkUsbDevice> devices = kc::mtk::scanMtkDevices();
        QString text = QStringLiteral("未连接");
        for (const kc::mtk::MtkUsbDevice& device : devices) {
            if (device.stage == kc::mtk::DeviceStage::Disconnected) continue;
            text = QStringLiteral("%1（%2）")
                       .arg(kc::mtk::deviceStageName(device.stage),
                            device.comPort.isEmpty() ? QStringLiteral("无端口") : device.comPort);
            break;
        }
        if (!guard) return;
        runOnUi([this, guard, text] {
            if (!guard) return;
            m_deviceValue->setText(text);
        });
    });
}

bool MtkFlashPage::ensureLicensed(const QString& action)
{
    return kc::MembershipService::ensureAllowed(QStringLiteral("MTK 刷写"), action);
}

void MtkFlashPage::connectDevice()
{
    if (m_busy) return;
    if (!ensureLicensed(QStringLiteral("mtk.connect"))) return;
    if (m_daPath.isEmpty()) {
        // 不阻塞连接，但要先把话说明白：没有 DA 就进不了高速通道。
        logWarning(QStringLiteral("尚未选择 DA 文件：可以先连上 BROM 再补选 DA，"
                                  "但读分区表 / 读写分区都需要 DA"));
    }
    ensureWorker();
    setBusy(true);
    m_stateBanner->setText(QStringLiteral("正在扫描 MTK 设备…"));
    logInfo(QStringLiteral(
        "正在扫描 MTK 设备（VID 0x0E8D：BROM 0x0003 / Preloader 0x2000 / DA 0x2001）…"));

    // 扫描在线程池里做（纯查询），拿到端口后再投给长驻 worker。
    QPointer<MtkFlashPage> guard(this);
    runPooled([this, guard] {
        kc::mtk::MtkUsbDevice target;
        QString failure;
        if (!kc::mtk::findMtkDevice(kc::mtk::DeviceStage::Disconnected, &target)) {
            failure = QStringLiteral(
                "未找到 MTK 设备。请将设备关机后按住音量键（或双键）插入 USB 进入 BROM/9008 模式。");
        } else if (target.comPort.isEmpty()) {
            failure = QStringLiteral(
                "已看到 MTK 设备（%1）但取不到 COM 口：请先安装 MTK USB 驱动（设备管理器无感叹号）。")
                          .arg(kc::mtk::deviceStageName(target.stage));
        }

        if (!guard) return;
        runOnUi([this, guard, target, failure] {
            if (!guard) return;
            if (!failure.isEmpty()) {
                setBusy(false);
                m_connected = false;
                error(failure);
                logError(failure);
                m_stateBanner->setText(failure);
                updateActionButtons();
                return;
            }

            m_deviceStageName = kc::mtk::deviceStageName(target.stage);
            m_connectedComPort = target.comPort;
            m_deviceValue->setText(QStringLiteral("%1（%2）")
                                       .arg(m_deviceStageName, target.comPort));
            logInfo(QStringLiteral("发现设备：%1（%2，PID 0x%3），开始握手…")
                        .arg(m_deviceStageName, target.comPort)
                        .arg(target.pid, 4, 16, QLatin1Char('0')));

            // 先把实验开关注入 worker 队列（同队列 FIFO ⇒ 必在 openAndBoot 之前执行）
            QMetaObject::invokeMethod(m_worker, "setExperimentalXmlDa", Qt::QueuedConnection,
                                      Q_ARG(bool, m_experimentalXmlDaCheck
                                                && m_experimentalXmlDaCheck->isChecked()));
            QMetaObject::invokeMethod(m_worker, "openAndBoot", Qt::QueuedConnection,
                                      Q_ARG(QString, target.comPort),
                                      Q_ARG(QString, m_daPath),
                                      Q_ARG(QString, preloaderPath()));
        });
    });
}

void MtkFlashPage::disconnectDevice()
{
    if (m_worker) m_worker->requestCancel();
    if (m_workerThread && m_workerThread->isRunning() && m_worker) {
        QMetaObject::invokeMethod(m_worker, "closeSession", Qt::BlockingQueuedConnection);
    }
    m_connectedComPort.clear();
    m_deviceStageName.clear();
    m_hwCode = 0;
    m_daReady = false;
    m_connected = false;
    m_infoDaValue->setText(QStringLiteral("未引导"));
    m_infoPortValue->setText(QStringLiteral("-"));
    m_deviceValue->setText(QStringLiteral("未连接"));
    m_hwCodeValue->setText(QStringLiteral("-"));
    // 🔴 断开必须把忙碌态一起复位，否则断开后再也点不动任何按钮（旧版缺陷 ⑦）。
    setBusy(false);
    m_stateBanner->setText(QStringLiteral("已断开 · 重新连接后可继续"));
    // 外壳状态栏也要跟着退回「等待连接」，否则断开之后底部一直挂着
    // 「● 已连接 MTK」的绿点（审计 P2-16）。
    setShellStatus(QStringLiteral("-"), QStringLiteral("-"), QStringLiteral("未连接"));
    ShellStatus::setEdlLink(QStringLiteral("正常"), QStringLiteral("●  等待连接"),
                            QStringLiteral("idle"));
    logInfo(QStringLiteral("已断开 MTK 设备连接（DA 会话已释放）"));
    updateActionButtons();
}

void MtkFlashPage::applyDeviceReading(const QString& stage, const QString& comPort,
                                      uint16_t hwCode)
{
    m_deviceValue->setText(QStringLiteral("%1（%2）").arg(stage, comPort));
    m_hwCodeValue->setText(hwCode == 0
                               ? QStringLiteral("-")
                               : QStringLiteral("0x%1").arg(hwCode, 4, 16, QLatin1Char('0')));
    m_infoPortValue->setText(comPort.isEmpty() ? QStringLiteral("-") : comPort);
    setShellStatus(QStringLiteral("MTK %1").arg(comPort), stage,
                   QStringLiteral("已连接"));
    ShellStatus::setEdlLink(QStringLiteral("正常"), QStringLiteral("●  已连接 MTK"),
                            QStringLiteral("ok"));
}

// ─────────────────────────────────────────────────────────────────────────────
//  传输流程
// ─────────────────────────────────────────────────────────────────────────────
QVector<int> MtkFlashPage::checkedRows() const
{
    QVector<int> rows;
    for (int i = 0; i < m_rows.size(); ++i) {
        if (m_rows.at(i).enabled) rows.append(i);
    }
    return rows;
}

QVector<int> MtkFlashPage::visibleRows() const
{
    QVector<int> rows;
    for (int i = 0; i < m_table->rowCount(); ++i) {
        if (!m_table->isRowHidden(i)) rows.append(i);
    }
    return rows;
}

QStringList MtkFlashPage::hiddenCheckedNames(const QVector<int>& rows) const
{
    // 勾选态属于「用户的意图」，过滤只影响**显示**，不该顺手取消人家的勾选。
    // 但操作一旦执行会作用于全部勾选行 —— 包括此刻看不见的那些。
    // 所以不改变行为，而是把「你以为只选了 3 个、其实选了 12 个」在确认框里说清楚
    // （审计 2026-11-03 P1-4：过滤后容易误擦/误写看不见的分区）。
    QStringList hidden;
    for (int index : rows) {
        if (index < 0 || index >= m_rows.size()) continue;
        if (m_table->isRowHidden(index)) hidden << m_rows.at(index).name;
    }
    return hidden;
}

bool MtkFlashPage::confirmGuard(const QString& title, const QString& text)
{
    return ThemedMessageBox::warning(this, title, text, QMessageBox::Yes | QMessageBox::No,
                                     QMessageBox::No) == QMessageBox::Yes;
}

bool MtkFlashPage::confirmProtected(const QVector<int>& rows, const QString& verb)
{
    QStringList protectedNames;
    for (int row : rows) {
        if (row < 0 || row >= m_rows.size()) continue;
        if (m_rows.at(row).guarded) protectedNames << m_rows.at(row).name;
    }
    if (protectedNames.isEmpty()) return true;

    logWarning(QStringLiteral("保护分区%1需要确认：%2")
                   .arg(verb, protectedNames.join(QStringLiteral(", "))));
    return confirmGuard(
        QStringLiteral("保护分区确认"),
        QStringLiteral("以下分区被标记为保护 / 关键分区：\n\n%1\n\n"
                       "%2错误内容（或直接擦掉）可能导致设备无法开机、"
                       "传感器 / 射频校准数据 / IMEI 丢失，且通常不可恢复。\n\n"
                       "确定要%2这些分区吗？")
            .arg(protectedNames.join(QStringLiteral(", ")), verb));
}

void MtkFlashPage::downloadSelected()
{
    if (!ensureLicensed(QStringLiteral("mtk.download"))) return;
    if (!m_connected) {
        error(QStringLiteral("请先连接设备"));
        return;
    }
    if (!m_daReady) {
        error(QStringLiteral("DA 尚未就绪：请选择 DA 文件后点「引导 DA」"));
        return;
    }
    if (m_busy) {
        error(QStringLiteral("有操作正在进行中"));
        return;
    }
    if (m_rows.isEmpty()) {
        error(QStringLiteral("还没有分区：先「读设备分区表」或载入 scatter 文件"));
        return;
    }

    QVector<int> rows;
    QStringList missing;
    for (int index : checkedRows()) {
        const Row& row = m_rows.at(index);
        if (row.imagePath.isEmpty() || !QFileInfo::exists(row.imagePath)) {
            missing << row.name;
            continue;
        }
        rows.append(index);
    }
    if (!missing.isEmpty()) {
        error(QStringLiteral("以下分区镜像缺失，请先指定：%1").arg(missing.join(QStringLiteral(", "))));
        logError(QStringLiteral("镜像缺失：%1（双击镜像列可单独指定）")
                     .arg(missing.join(QStringLiteral(", "))));
        return;
    }
    if (rows.isEmpty()) {
        error(QStringLiteral("没有勾选任何分区"));
        return;
    }
    // 过滤态下勾选可能包含看不见的行 —— 与擦除同一口径，明说。
    const QStringList hiddenRows = hiddenCheckedNames(rows);
    if (!hiddenRows.isEmpty()) {
        logWarning(QStringLiteral("注意：勾选中另有 %1 个分区被搜索框过滤、当前看不见，"
                                  "它们也会被写入：%2")
                       .arg(hiddenRows.size())
                       .arg(hiddenRows.join(QStringLiteral(", "))));
    }
    if (!confirmProtected(rows, QStringLiteral("写入"))) return;

    // 组作业（镜像路径在本线程算好，worker 只做 IO）
    QVector<kc::mtk::MtkJob> jobs;
    jobs.reserve(rows.size());
    quint64 totalBytes = 0;
    for (int index : rows) {
        const Row& row = m_rows.at(index);
        kc::mtk::MtkJob job;
        job.row = index;
        job.name = row.name;
        job.filePath = row.imagePath;
        job.addr = row.addr;
        // size 给**分区容量**：引擎按镜像实际长度写、末块补零到 512，
        // 但会先校验「补齐后长度 ≤ size」，所以这里必须是容量而不是镜像长度。
        job.size = row.size;
        job.region = row.region;
        job.storage = row.storage;
        jobs.append(job);
        totalBytes += row.size;
    }

    m_taskTotalBytes = totalBytes;
    m_taskDoneBytes = 0;
    setBusy(true);
    resetProgress();
    m_stateBanner->setText(QStringLiteral("正在写入 %1 个分区…").arg(jobs.size()));
    logInfo(QStringLiteral("开始写入：%1 个分区，合计 %2")
                .arg(jobs.size())
                .arg(formatSize(static_cast<qint64>(totalBytes))));
    // 标记「这次是写入」，jobsFinished 里据它决定是否接着做写入后校验。
    m_lastJobWasWrite = true;
    if (!QMetaObject::invokeMethod(m_worker, "writeJobs", Qt::QueuedConnection,
                                   Q_ARG(QVector<kc::mtk::MtkJob>, jobs))) {
        m_lastJobWasWrite = false;
        // 派发失败时 busy 已经打出去了，必须自己收回来（否则按钮永久变灰）。
        setBusy(false);
        const QString text = QStringLiteral("内部错误：写入作业没能派发（引擎接口不匹配）");
        error(text);
        logError(text);
        m_stateBanner->setText(text);
    }
}

void MtkFlashPage::readbackSelected()
{
    if (!ensureLicensed(QStringLiteral("mtk.readback"))) return;
    if (!m_connected) {
        error(QStringLiteral("请先连接设备"));
        return;
    }
    if (!m_daReady) {
        error(QStringLiteral("DA 尚未就绪：读回分区同样需要 DA 高速通道"));
        return;
    }
    if (m_busy) {
        error(QStringLiteral("有操作正在进行中"));
        return;
    }
    if (m_rows.isEmpty()) {
        error(QStringLiteral("还没有分区：先「读设备分区表」或载入 scatter 文件"));
        return;
    }

    const QVector<int> rows = checkedRows();
    if (rows.isEmpty()) {
        error(QStringLiteral("没有勾选任何分区"));
        return;
    }

    const QString outDir = readbackDirectory();
    if (!QDir().mkpath(outDir)) {
        error(QStringLiteral("无法创建读回目录：%1").arg(QDir::toNativeSeparators(outDir)));
        return;
    }

    QVector<kc::mtk::MtkJob> jobs;
    jobs.reserve(rows.size());
    quint64 totalBytes = 0;
    for (int index : rows) {
        const Row& row = m_rows.at(index);
        kc::mtk::MtkJob job;
        job.row = index;
        job.name = row.name;
        job.filePath = QDir(outDir).absoluteFilePath(row.name + QStringLiteral(".img"));
        job.addr = row.addr;
        job.size = row.size;
        job.region = row.region;
        job.storage = row.storage;
        jobs.append(job);
        totalBytes += row.size;
    }

    setInfoReadbackPath(outDir);
    m_taskTotalBytes = totalBytes;
    m_taskDoneBytes = 0;
    setBusy(true);
    resetProgress();
    m_stateBanner->setText(QStringLiteral("正在读回 %1 个分区…").arg(jobs.size()));
    logInfo(QStringLiteral("读回文件将保存到：%1").arg(QDir::toNativeSeparators(outDir)));
    logInfo(QStringLiteral("开始读回：%1 个分区，合计 %2")
                .arg(jobs.size())
                .arg(formatSize(static_cast<qint64>(totalBytes))));
    if (!QMetaObject::invokeMethod(m_worker, "readJobs", Qt::QueuedConnection,
                                   Q_ARG(QVector<kc::mtk::MtkJob>, jobs))) {
        setBusy(false);
        const QString text = QStringLiteral("内部错误：读回作业没能派发（引擎接口不匹配）");
        error(text);
        logError(text);
        m_stateBanner->setText(text);
    }
}

// 擦除 = DA 的 FORMAT。与写入最大的区别：**没有镜像可回滚**，
// 所以这里挡两道 —— ① 总量/清单确认（默认 No）；② 保护分区二次确认。
void MtkFlashPage::eraseSelected()
{
    if (!ensureLicensed(QStringLiteral("mtk.erase"))) return;
    if (!m_connected) {
        error(QStringLiteral("请先连接设备"));
        return;
    }
    if (!m_daReady) {
        error(QStringLiteral("DA 尚未就绪：擦除同样需要 DA 高速通道"));
        return;
    }
    if (m_busy) {
        error(QStringLiteral("有操作正在进行中"));
        return;
    }
    if (m_rows.isEmpty()) {
        error(QStringLiteral("还没有分区：先「读设备分区表」或载入 scatter 文件"));
        return;
    }

    const QVector<int> rows = checkedRows();
    if (rows.isEmpty()) {
        error(QStringLiteral("没有勾选任何分区"));
        return;
    }

    QStringList names;
    quint64 total = 0;
    for (int index : rows) {
        names << m_rows.at(index).name;
        total += m_rows.at(index).size;
    }
    // 过滤态下勾选可能包含看不见的行 —— 明说，别让用户以为只擦了几个。
    const QStringList hidden = hiddenCheckedNames(rows);
    QString extra;
    if (!hidden.isEmpty()) {
        extra = QStringLiteral("\n\n⚠ 其中 %1 个分区被搜索框过滤、当前看不见：\n%2")
                    .arg(hidden.size())
                    .arg(hidden.join(QStringLiteral(", ")));
    }
    if (!confirmGuard(QStringLiteral("确认擦除"),
                      QStringLiteral("即将擦除 %1 个分区（共 %2）：\n\n%3\n\n"
                                     "擦除会把分区内容清零 / 置为未定义，**没有镜像可以回滚**。\n"
                                     "擦掉 preloader / boot / vbmeta 等关键分区可能导致设备无法开机。\n\n"
                                     "确定继续吗？%4")
                          .arg(rows.size())
                          .arg(formatSize(static_cast<qint64>(total)))
                          .arg(names.join(QStringLiteral(", ")), extra))) {
        logInfo(QStringLiteral("已取消：擦除未确认"));
        return;
    }
    if (!confirmProtected(rows, QStringLiteral("擦除"))) return;

    QVector<kc::mtk::MtkJob> jobs;
    jobs.reserve(rows.size());
    for (int index : rows) {
        const Row& row = m_rows.at(index);
        kc::mtk::MtkJob job;
        job.row = index;
        job.name = row.name;
        job.addr = row.addr;   // 擦除不需要镜像路径
        job.size = row.size;
        job.region = row.region;
        job.storage = row.storage;
        jobs.append(job);
    }

    m_taskTotalBytes = total;
    m_taskDoneBytes = 0;
    setBusy(true);
    resetProgress();
    m_stateBanner->setText(QStringLiteral("正在擦除 %1 个分区…").arg(jobs.size()));
    logWarning(QStringLiteral("开始擦除 %1 个分区（不可回滚）").arg(jobs.size()));
    QMetaObject::invokeMethod(m_worker, "formatJobs", Qt::QueuedConnection,
                              Q_ARG(QVector<kc::mtk::MtkJob>, jobs));
}

// ─────────────────────────────────────────────────────────────────────────────
//  MTK9400-Pro 深度功能（GPT / 深度备份 / 固件包 / super / 自定义地址）
//  所有「写设备」动作都复用同一条 MtkWorker 通道；纯文件动作在当前线程完成。
// ─────────────────────────────────────────────────────────────────────────────
namespace {

QString deepFunctionDir(const QString& prefix)
{
    const QString base = QStandardPaths::writableLocation(QStandardPaths::DownloadLocation);
    return QDir(base.isEmpty() ? QDir::currentPath() : base)
        .filePath(QStringLiteral("%1-%2").arg(prefix,
            QDateTime::currentDateTime().toString(QStringLiteral("yyyyMMdd-HHmmss"))));
}

} // namespace

void MtkFlashPage::backupGpt()
{
    if (m_busy) return;
    if (!ensureLicensed(QStringLiteral("mtk.gpt_backup"))) return;
    const auto it = m_gptRawByLun.constFind(m_currentLun);
    if (it == m_gptRawByLun.constEnd() || it->isEmpty()) {
        error(QStringLiteral("请先读取 LUN %1 的分区表，再备份 GPT").arg(m_currentLun));
        return;
    }
    const QString parent = QFileDialog::getExistingDirectory(
        this, QStringLiteral("选择 GPT 备份的父目录"),
        QStandardPaths::writableLocation(QStandardPaths::DownloadLocation),
        QFileDialog::ShowDirsOnly);
    if (parent.isEmpty()) return;

    QString parseError;
    kc::mtk::MtkGptImage image;
    if (!kc::mtk::MtkGpt::fromPrimaryBlock(*it, m_gptSectorSize, &image, &parseError)) {
        error(QStringLiteral("解析当前 GPT 失败：%1").arg(parseError));
        logError(parseError);
        return;
    }
    const QString directory = QDir(parent).filePath(
        QStringLiteral("gpt-lun%1-%2")
            .arg(QString::number(m_currentLun),
                 QDateTime::currentDateTime().toString(QStringLiteral("yyyyMMdd-HHmmss"))));
    if (!kc::mtk::MtkGpt::saveDirectory(image, directory, &parseError)) {
        error(QStringLiteral("保存 GPT 备份失败：%1").arg(parseError));
        logError(parseError);
        return;
    }
    success(QStringLiteral("GPT 已备份到：%1").arg(QDir::toNativeSeparators(directory)));
    logSuccess(kc::mtk::MtkGpt::summaryText(image));
}

void MtkFlashPage::verifyGptBackup()
{
    if (m_busy) return;
    const QString directory = QFileDialog::getExistingDirectory(
        this, QStringLiteral("选择 GPT 备份目录"),
        QStandardPaths::writableLocation(QStandardPaths::DownloadLocation),
        QFileDialog::ShowDirsOnly);
    if (directory.isEmpty()) return;

    QString parseError;
    kc::mtk::MtkGptImage image;
    if (!kc::mtk::MtkGpt::loadDirectory(directory, &image, &parseError)) {
        error(QStringLiteral("GPT 备份校验失败：%1").arg(parseError));
        logError(parseError);
        return;
    }
    const QStringList problems = image.validate();
    if (!problems.isEmpty()) {
        error(QStringLiteral("GPT 备份不自洽：%1").arg(problems.join(QStringLiteral("；"))));
        return;
    }
    success(QStringLiteral("GPT 备份完整（pgpt / sgpt / gpt.json 校验通过）"));
    logSuccess(kc::mtk::MtkGpt::summaryText(image));
}

void MtkFlashPage::restoreGptBackup()
{
    if (!ensureLicensed(QStringLiteral("mtk.gpt_restore"))) return;
    if (!m_connected || !m_daReady || m_busy) {
        error(QStringLiteral("请先连接设备并引导 DA，且当前没有其它任务"));
        return;
    }
    const QString directory = QFileDialog::getExistingDirectory(
        this, QStringLiteral("选择要恢复的 GPT 备份目录"),
        QStandardPaths::writableLocation(QStandardPaths::DownloadLocation),
        QFileDialog::ShowDirsOnly);
    if (directory.isEmpty()) return;

    QString parseError;
    kc::mtk::MtkGptImage image;
    if (!kc::mtk::MtkGpt::loadDirectory(directory, &image, &parseError)) {
        error(parseError);
        return;
    }
    if (ThemedMessageBox::question(this, QStringLiteral("恢复 GPT"),
            QStringLiteral("即将把备份的 PGPT（LBA0）和 SGPT（LBA %1）写回设备：\n%2\n\n"
                           "错误的 GPT 会让设备无法开机、分区全部丢失。确定继续吗？")
                .arg(image.backupStartLba)
                .arg(kc::mtk::MtkGpt::summaryText(image)),
            QMessageBox::Yes | QMessageBox::No, QMessageBox::No) != QMessageBox::Yes) {
        logInfo(QStringLiteral("已取消：GPT 恢复未确认"));
        return;
    }

    const QString region = regionForLun(selectedStorage(), 0);
    QVector<kc::mtk::MtkJob> jobs;
    auto addJob = [&](const QString& file, quint64 addr, quint64 size, const QString& name) {
        kc::mtk::MtkJob job;
        job.row = -1;
        job.name = name;
        job.filePath = QDir(directory).absoluteFilePath(file);
        job.addr = addr;
        job.size = size;
        job.region = region;
        job.storage = selectedStorage();
        jobs.append(job);
    };
    addJob(QStringLiteral("pgpt.bin"), 0,
           static_cast<quint64>(image.primaryRaw.size()), QStringLiteral("PGPT"));
    addJob(QStringLiteral("sgpt.bin"), image.backupStartLba * image.sectorSize,
           static_cast<quint64>(image.backupRaw.size()), QStringLiteral("SGPT"));

    m_taskTotalBytes = jobs.at(0).size + jobs.at(1).size;
    m_taskDoneBytes = 0;
    m_lastJobWasWrite = false;
    setBusy(true);
    resetProgress();
    m_stateBanner->setText(QStringLiteral("正在恢复 GPT（主 + 备）…"));
    if (!QMetaObject::invokeMethod(m_worker, "writeJobs", Qt::QueuedConnection,
                                   Q_ARG(QVector<kc::mtk::MtkJob>, jobs))) {
        setBusy(false);
        error(QStringLiteral("内部错误：GPT 恢复作业没能派发"));
    }
}

void MtkFlashPage::rebuildGptFromScatter()
{
    if (!ensureLicensed(QStringLiteral("mtk.gpt_rebuild"))) return;
    if (!m_connected || !m_daReady || m_busy) {
        error(QStringLiteral("请先连接设备并引导 DA，且当前没有其它任务"));
        return;
    }
    if (m_scatterPath.isEmpty() || !QFileInfo::exists(m_scatterPath)) {
        error(QStringLiteral("请先载入 scatter 文件"));
        return;
    }

    const kc::mtk::ScatterInfo scatter = kc::mtk::ScatterParser::parseFile(m_scatterPath);
    if (!scatter.valid) {
        error(QStringLiteral("scatter 解析失败：%1").arg(scatter.errorMessage));
        return;
    }
    QVector<kc::mtk::GptPartitionInput> layout;
    for (const kc::mtk::ScatterPartition& part : scatter.partitions) {
        const QString upper = part.region.toUpper();
        if (part.name.isEmpty() || part.startAddress == 0 || part.size == 0) continue;
        if (!upper.contains(QStringLiteral("USER")) && !upper.contains(QStringLiteral("LU0"))) continue;
        layout.append({ part.name, part.startAddress, part.size, part.region });
    }
    QString parseError;
    kc::mtk::MtkGptImage image;
    if (!kc::mtk::MtkGpt::buildFromLayout(layout, 0, m_gptSectorSize, {}, &image, &parseError)) {
        error(QStringLiteral("由 scatter 生成 GPT 失败：%1").arg(parseError));
        return;
    }
    const QString directory = deepFunctionDir(QStringLiteral("gpt-rebuilt"));
    if (!kc::mtk::MtkGpt::saveDirectory(image, directory, &parseError)) {
        error(parseError);
        return;
    }
    if (ThemedMessageBox::question(this, QStringLiteral("重建 GPT"),
            QStringLiteral("即将按 scatter 生成并写入完整 GPT（主 + 备），共 %1 个分区。\n"
                           "原分区表会被完整替换，确定继续吗？\n\n备份已存到：%2")
                .arg(image.usedEntries().size()).arg(QDir::toNativeSeparators(directory)),
            QMessageBox::Yes | QMessageBox::No, QMessageBox::No) != QMessageBox::Yes) {
        logInfo(QStringLiteral("已取消：GPT 重建未确认"));
        return;
    }
    const QString region = regionForLun(selectedStorage(), 0);
    QVector<kc::mtk::MtkJob> jobs;
    auto addJob = [&](const QString& file, quint64 addr, quint64 size, const QString& name) {
        kc::mtk::MtkJob job;
        job.row = -1;
        job.name = name;
        job.filePath = QDir(directory).absoluteFilePath(file);
        job.addr = addr;
        job.size = size;
        job.region = region;
        job.storage = selectedStorage();
        jobs.append(job);
    };
    addJob(QStringLiteral("pgpt.bin"), 0,
           static_cast<quint64>(image.primaryRaw.size()), QStringLiteral("PGPT"));
    addJob(QStringLiteral("sgpt.bin"), image.backupStartLba * image.sectorSize,
           static_cast<quint64>(image.backupRaw.size()), QStringLiteral("SGPT"));
    m_taskTotalBytes = jobs.at(0).size + jobs.at(1).size;
    m_taskDoneBytes = 0;
    m_lastJobWasWrite = false;
    setBusy(true);
    resetProgress();
    m_stateBanner->setText(QStringLiteral("正在写入重建的 GPT…"));
    if (!QMetaObject::invokeMethod(m_worker, "writeJobs", Qt::QueuedConnection,
                                   Q_ARG(QVector<kc::mtk::MtkJob>, jobs))) {
        setBusy(false);
        error(QStringLiteral("内部错误：GPT 重建作业没能派发"));
    }
}

void MtkFlashPage::openFirmwarePackage()
{
    if (m_busy) return;
    const QString path = QFileDialog::getOpenFileName(this, QStringLiteral("选择固件包"),
        QStandardPaths::writableLocation(QStandardPaths::DownloadLocation),
        QStringLiteral("固件包 (*.zip *.ofp *.bin *.txt *.xml);;所有文件 (*)"));
    if (path.isEmpty()) return;

    auto package = std::make_shared<kc::mtk::FirmwarePackage>();
    QString loadError;
    if (!kc::mtk::FirmwarePackage::load(path, package.get(), &loadError)) {
        error(QStringLiteral("固件包解析失败：%1").arg(loadError));
        logError(loadError);
        return;
    }
    if (!package->errors.isEmpty()) {
        logWarning(QStringLiteral("固件包提示：%1").arg(package->errors.join(QStringLiteral("；"))));
    }
    const QStringList modes = {
        QStringLiteral("repair · 修复（boot/system/modem）"),
        QStringLiteral("full · 完整（另含 bootloader）"),
        QStringLiteral("all · 全部（另含 preloader / 关键分区）"),
    };
    bool accepted = false;
    const QString picked = QInputDialog::getItem(this, QStringLiteral("选择载入模式"),
        QStringLiteral("按组载入镜像（后续仍可手动调整勾选）"), modes, 0, false, &accepted);
    if (!accepted) return;
    const QString mode = picked.startsWith(QStringLiteral("full")) ? QStringLiteral("full")
        : picked.startsWith(QStringLiteral("all")) ? QStringLiteral("all") : QStringLiteral("repair");
    package->selectMode(mode);

    QStringList pendingNames;
    for (const kc::mtk::FirmwareItem& item : package->items) {
        if (item.selected && item.pending && !pendingNames.contains(item.name)) {
            pendingNames.append(item.name);
        }
    }
    if (!pendingNames.isEmpty()) {
        QString materialError;
        if (!package->materialize(pendingNames, &materialError)) {
            error(QStringLiteral("payload 解包失败：%1").arg(materialError));
            logError(materialError);
            return;
        }
    }

    const kc::mtk::StorageType storage = selectedStorage();
    QVector<Row> added;
    for (const kc::mtk::FirmwareItem& item : package->items) {
        if (!item.selected || item.logical || item.pending) continue;
        if (item.image.isEmpty() || !QFileInfo::exists(item.image)) continue;
        bool merged = false;
        for (Row& row : m_rows) {
            if (row.name.compare(item.name, Qt::CaseInsensitive) != 0) continue;
            row.imagePath = item.image;
            row.enabled = true;
            merged = true;
            break;
        }
        if (merged) continue;
        if (item.start == 0 && item.partitionSize == 0) {
            // payload / OFP 镜像没有物理地址：先读设备 GPT 建立行，再载入固件包按名字匹配，
            // 绝不能自作主张从 LBA0 开始写（那样会把 GPT / preloader 全盖掉）。
            logWarning(QStringLiteral("跳过无地址分区 %1：请先读设备分区表再载入固件包")
                           .arg(item.name));
            continue;
        }
        Row row;
        row.name = item.name;
        row.imagePath = item.image;
        row.addr = item.start;
        row.size = item.partitionSize > 0 ? item.partitionSize : item.fileSize;
        row.region = item.region.isEmpty() ? regionForLun(storage, 0) : item.region;
        row.storage = storage;
        row.isDownload = item.isDownload;
        row.guarded = isCriticalPartitionName(item.name);
        if (m_protectPartitionsCheck && !m_protectPartitionsCheck->isChecked()) row.guarded = false;
        row.enabled = true;
        row.sourceKey = QStringLiteral("firmware");
        row.sourceShort = QStringLiteral("固件包");
        added.append(row);
    }
    if (!added.isEmpty() && !std::any_of(m_sources.cbegin(), m_sources.cend(),
            [](const SourceEntry& source) { return source.key == QLatin1String("firmware"); })) {
        m_sources.append({ QStringLiteral("firmware"), QStringLiteral("固件包"),
                           QStringLiteral("固件包 · %1").arg(QFileInfo(path).fileName()) });
    }
    m_firmwarePackage = package;   // 持有 sparse / payload 临时目录直到写机完成
    m_rows += added;
    rebuildSourceCombo();
    refreshTable();
    updateCheckSummary();
    updateActionButtons();
    success(QStringLiteral("固件包已载入：%1 个镜像，新增 %2 行")
                .arg(package->selectedItems().size()).arg(added.size()));
}

void MtkFlashPage::deepBackupSelected()
{
    if (!ensureLicensed(QStringLiteral("mtk.deep_backup"))) return;
    if (!m_connected || !m_daReady || m_busy) {
        error(QStringLiteral("请先连接设备并引导 DA，且当前没有其它任务"));
        return;
    }
    const QVector<int> rows = checkedRows();
    if (rows.isEmpty()) {
        error(QStringLiteral("没有勾选任何分区"));
        return;
    }
    const QString parent = QFileDialog::getExistingDirectory(
        this, QStringLiteral("选择深度备份的父目录"),
        QStandardPaths::writableLocation(QStandardPaths::DownloadLocation),
        QFileDialog::ShowDirsOnly);
    if (parent.isEmpty()) return;
    const QString directory = QDir(parent).filePath(
        QStringLiteral("mtk-backup-%1").arg(
            QDateTime::currentDateTime().toString(QStringLiteral("yyyyMMdd-HHmmss"))));
    if (!QDir().mkpath(directory)) {
        error(QStringLiteral("无法创建备份目录：%1").arg(QDir::toNativeSeparators(directory)));
        return;
    }

    QVector<kc::mtk::MtkJob> jobs;
    QVector<kc::mtk::BackupPartitionInput> parts;
    quint64 total = 0;
    for (int index : rows) {
        const Row& row = m_rows.at(index);
        const QString upperRegion = row.region.toUpper();
        if (!upperRegion.contains(QStringLiteral("USER"))
            && !upperRegion.contains(QStringLiteral("LU0"))) {
            logWarning(QStringLiteral("深度备份跳过非用户区分区 %1（%2）：清单只记录用户区 LBA")
                           .arg(row.name, row.region));
            continue;
        }
        const QString file = kc::mtk::MtkBackup::safeFilename(row.name) + QStringLiteral(".bin");
        kc::mtk::MtkJob job;
        job.row = -1;
        job.name = row.name;
        job.filePath = QDir(directory).absoluteFilePath(file);
        job.addr = row.addr;
        job.size = row.size;
        job.region = row.region;
        job.storage = row.storage;
        jobs.append(job);
        parts.append({ row.name, row.addr / m_gptSectorSize, row.size });
        total += row.size;
    }
    if (jobs.isEmpty()) {
        error(QStringLiteral("勾选的分区里没有用户区分区（BOOT / RPMB 不走 GPT LBA 备份）"));
        return;
    }

    m_pendingBackupDir = directory;
    m_pendingBackupParts = parts;
    m_pendingBackupTarget = {};
    m_pendingBackupTarget.sectorSize = m_gptSectorSize;
    m_taskTotalBytes = total;
    m_taskDoneBytes = 0;
    setBusy(true);
    resetProgress();
    m_stateBanner->setText(QStringLiteral("正在备份 %1 个分区…").arg(jobs.size()));
    logInfo(QStringLiteral("深度备份目录：%1").arg(QDir::toNativeSeparators(directory)));
    if (!QMetaObject::invokeMethod(m_worker, "readJobs", Qt::QueuedConnection,
                                   Q_ARG(QVector<kc::mtk::MtkJob>, jobs))) {
        m_pendingBackupDir.clear();
        setBusy(false);
        error(QStringLiteral("内部错误：备份读回作业没能派发"));
    }
}

void MtkFlashPage::finalizeDeepBackup(const QString& directory)
{
    QJsonObject gptMeta;
    const auto gptIt = m_gptRawByLun.constFind(m_currentLun);
    if (gptIt != m_gptRawByLun.constEnd() && !gptIt->isEmpty()) {
        QString gptError;
        kc::mtk::MtkGptImage image;
        if (kc::mtk::MtkGpt::fromPrimaryBlock(*gptIt, m_gptSectorSize, &image, &gptError)) {
            const QString gptDir = QDir(directory).filePath(QStringLiteral("gpt"));
            if (kc::mtk::MtkGpt::saveDirectory(image, gptDir, &gptError)) {
                gptMeta.insert(QStringLiteral("directory"), QStringLiteral("gpt"));
                gptMeta.insert(QStringLiteral("total_sectors"),
                               static_cast<qint64>(image.totalSectors));
                gptMeta.insert(QStringLiteral("disk_guid"), image.diskGuidString());
            } else {
                logWarning(QStringLiteral("GPT 备份失败：%1").arg(gptError));
            }
        } else {
            logWarning(QStringLiteral("GPT 解析失败：%1").arg(gptError));
        }
    }

    kc::mtk::BackupManifest manifest;
    QString manifestError;
    if (!kc::mtk::MtkBackup::makeManifest(m_pendingBackupTarget, m_pendingBackupParts,
                                          directory, {}, gptMeta, {}, &manifest, &manifestError)
        || !kc::mtk::MtkBackup::saveManifest(manifest, directory, &manifestError)) {
        error(QStringLiteral("生成备份清单失败：%1").arg(manifestError));
        logError(manifestError);
        return;
    }
    success(QStringLiteral("深度备份完成：%1 个分区，目录 %2")
                .arg(manifest.items.size()).arg(QDir::toNativeSeparators(directory)));
    logSuccess(QStringLiteral("manifest.json 已写入（SHA-256 逐文件校验）"));
}

void MtkFlashPage::deepRestore()
{
    if (!ensureLicensed(QStringLiteral("mtk.deep_restore"))) return;
    if (!m_connected || !m_daReady || m_busy) {
        error(QStringLiteral("请先连接设备并引导 DA，且当前没有其它任务"));
        return;
    }
    const QString directory = QFileDialog::getExistingDirectory(
        this, QStringLiteral("选择备份目录"),
        QStandardPaths::writableLocation(QStandardPaths::DownloadLocation),
        QFileDialog::ShowDirsOnly);
    if (directory.isEmpty()) return;

    kc::mtk::BackupManifest manifest;
    QString parseError;
    if (!kc::mtk::MtkBackup::loadManifest(directory, &manifest, &parseError)) {
        error(parseError);
        return;
    }
    const QStringList verifyErrors = kc::mtk::MtkBackup::verifyBackup(manifest, directory);
    if (!verifyErrors.isEmpty()) {
        error(QStringLiteral("备份校验失败：%1").arg(verifyErrors.join(QStringLiteral("；"))));
        return;
    }

    kc::mtk::BackupTarget target;
    target.sectorSize = m_gptSectorSize;
    QStringList matchErrors = kc::mtk::MtkBackup::matchTarget(manifest, target);
    bool allowGuid = false;
    bool allowSize = false;
    if (!matchErrors.isEmpty()) {
        if (ThemedMessageBox::question(this, QStringLiteral("目标设备不一致"),
                QStringLiteral("%1\n\n仍要继续吗？（仅建议同型号换板 / 救砖时使用）")
                    .arg(matchErrors.join(QStringLiteral("；"))),
                QMessageBox::Yes | QMessageBox::No, QMessageBox::No) != QMessageBox::Yes) {
            return;
        }
        allowGuid = true;
        allowSize = true;
        matchErrors.clear();
    }

    QStringList groups = kc::mtk::MtkBackup::knownGroups();
    groups.prepend(QStringLiteral("全部"));
    bool accepted = false;
    const QString group = QInputDialog::getItem(this, QStringLiteral("选择恢复范围"),
        QStringLiteral("只恢复选中的分组"), groups, 0, false, &accepted);
    if (!accepted) return;
    const QStringList wantedGroups = (group == QStringLiteral("全部")) ? QStringList() : QStringList{ group };

    QVector<kc::mtk::MtkBackup::RestoreItem> plan;
    if (!kc::mtk::MtkBackup::restorePlan(manifest, directory, wantedGroups, {}, target,
                                         allowGuid, allowSize, &plan, &parseError)) {
        error(parseError);
        return;
    }
    QStringList names;
    quint64 total = 0;
    for (const auto& item : plan) {
        names << item.name;
        total += item.size;
    }
    if (ThemedMessageBox::question(this, QStringLiteral("确认恢复"),
            QStringLiteral("即将写回 %1 个分区（共 %2）：\n%3\n\n"
                           "写错分区可能导致设备无法开机。确定继续吗？")
                .arg(plan.size()).arg(formatSize(static_cast<qint64>(total)))
                .arg(names.join(QStringLiteral(", "))),
            QMessageBox::Yes | QMessageBox::No, QMessageBox::No) != QMessageBox::Yes) {
        logInfo(QStringLiteral("已取消：备份恢复未确认"));
        return;
    }

    const QString region = regionForLun(selectedStorage(), 0);
    QVector<kc::mtk::MtkJob> jobs;
    for (const auto& item : plan) {
        const QString file = QDir(directory).absoluteFilePath(QFileInfo(item.file).fileName());
        const quint64 aligned = ((qMax(item.sizeBytes, item.size) + 511) / 512) * 512;
        kc::mtk::MtkJob job;
        job.row = -1;
        job.name = item.name;
        job.filePath = file;
        job.addr = item.startLba * manifest.sectorSize;
        job.size = aligned;
        job.region = region;
        job.storage = selectedStorage();
        jobs.append(job);
        total += aligned;
    }
    m_taskTotalBytes = total;
    m_taskDoneBytes = 0;
    m_lastJobWasWrite = false;
    setBusy(true);
    resetProgress();
    m_stateBanner->setText(QStringLiteral("正在恢复 %1 个分区…").arg(jobs.size()));
    if (!QMetaObject::invokeMethod(m_worker, "writeJobs", Qt::QueuedConnection,
                                   Q_ARG(QVector<kc::mtk::MtkJob>, jobs))) {
        setBusy(false);
        error(QStringLiteral("内部错误：备份恢复作业没能派发"));
    }
}

void MtkFlashPage::customAddressJob(const QString& action)
{
    if (!ensureLicensed(QStringLiteral("mtk.custom_io"))) return;
    if (!m_connected || !m_daReady || m_busy) {
        error(QStringLiteral("请先连接设备并引导 DA，且当前没有其它任务"));
        return;
    }

    bool accepted = false;
    const QString addrText = QInputDialog::getText(this, QStringLiteral("自定义地址"),
        QStringLiteral("物理起始地址（十六进制 0x… 或十进制，必须 512 对齐）"),
        QLineEdit::Normal, QStringLiteral("0x0"), &accepted);
    if (!accepted || addrText.isEmpty()) return;
    quint64 addr = 0;
    if (!kc::mtk::ScatterParser::parseNumber(addrText, &addr)) {
        error(QStringLiteral("地址格式无效：%1").arg(addrText));
        return;
    }
    const QString sizeText = QInputDialog::getText(this, QStringLiteral("自定义长度"),
        QStringLiteral("操作字节数（必须 512 的倍数）"), QLineEdit::Normal,
        QStringLiteral("0x100000"), &accepted);
    if (!accepted || sizeText.isEmpty()) return;
    quint64 size = 0;
    if (!kc::mtk::ScatterParser::parseNumber(sizeText, &size) || size == 0) {
        error(QStringLiteral("长度格式无效：%1").arg(sizeText));
        return;
    }
    if (addr % 512 != 0 || size % 512 != 0) {
        error(QStringLiteral("地址和长度都必须按 512 字节对齐"));
        return;
    }

    kc::mtk::MtkJob job;
    job.row = -1;
    job.name = QStringLiteral("custom@0x%1").arg(addr, 0, 16);
    job.addr = addr;
    job.size = size;
    job.region = regionForLun(selectedStorage(), m_currentLun);
    job.storage = selectedStorage();

    const QString title = action == QStringLiteral("read") ? QStringLiteral("自定义读回")
        : action == QStringLiteral("write") ? QStringLiteral("自定义写入")
                                            : QStringLiteral("自定义擦除");
    if (action == QStringLiteral("read")) {
        job.filePath = QFileDialog::getSaveFileName(this, QStringLiteral("保存读回数据"),
            QDir(deepFunctionDir(QStringLiteral("custom-read"))).absoluteFilePath(
                QStringLiteral("0x%1.bin").arg(addr, 0, 16)),
            QStringLiteral("二进制镜像 (*.bin *.img);;所有文件 (*)"));
        if (job.filePath.isEmpty()) return;
    } else {
        if (ThemedMessageBox::question(this, title,
                QStringLiteral("即将对 %1 偏移 0x%2 执行 %3，长度 0x%4（%5）。\n\n"
                               "该操作直接写存储物理地址，不可回滚。确定继续吗？")
                    .arg(job.region)
                    .arg(addr, 0, 16)
                    .arg(action == QStringLiteral("write") ? QStringLiteral("写入")
                                                           : QStringLiteral("擦除"))
                    .arg(size, 0, 16)
                    .arg(formatSize(static_cast<qint64>(size))),
                QMessageBox::Yes | QMessageBox::No, QMessageBox::No) != QMessageBox::Yes) {
            return;
        }
        if (action == QStringLiteral("write")) {
            job.filePath = QFileDialog::getOpenFileName(this, QStringLiteral("选择写入文件"),
                QStandardPaths::writableLocation(QStandardPaths::DownloadLocation),
                QStringLiteral("二进制镜像 (*.bin *.img);;所有文件 (*)"));
            if (job.filePath.isEmpty()) return;
            const qint64 fileSize = QFileInfo(job.filePath).size();
            if (static_cast<quint64>(fileSize) > size) {
                error(QStringLiteral("文件（%1 字节）大于指定长度（%2 字节）")
                          .arg(fileSize).arg(size));
                return;
            }
        }
    }

    QVector<kc::mtk::MtkJob> jobs{ job };
    m_taskTotalBytes = size;
    m_taskDoneBytes = 0;
    m_lastJobWasWrite = false;
    setBusy(true);
    resetProgress();
    m_stateBanner->setText(QStringLiteral("%1：0x%2 + 0x%3 …")
                               .arg(title).arg(addr, 0, 16).arg(size, 0, 16));
    const char* slot = action == QStringLiteral("read") ? "readJobs"
        : action == QStringLiteral("write") ? "writeJobs" : "formatJobs";
    if (!QMetaObject::invokeMethod(m_worker, slot, Qt::QueuedConnection,
                                   Q_ARG(QVector<kc::mtk::MtkJob>, jobs))) {
        setBusy(false);
        error(QStringLiteral("内部错误：自定义作业没能派发"));
    }
}

void MtkFlashPage::expandSparseImage()
{
    const QString source = QFileDialog::getOpenFileName(this, QStringLiteral("选择 sparse 镜像"),
        QStandardPaths::writableLocation(QStandardPaths::DownloadLocation),
        QStringLiteral("稀疏镜像 (*.img *.bin *.sparse);;所有文件 (*)"));
    if (source.isEmpty()) return;
    const QString output = QFileDialog::getSaveFileName(this, QStringLiteral("raw 输出文件"),
        QDir(QFileInfo(source).absolutePath()).filePath(
            QFileInfo(source).completeBaseName() + QStringLiteral(".raw")),
        QStringLiteral("raw 镜像 (*.img *.bin);;所有文件 (*)"));
    if (output.isEmpty()) return;

    QFile input(source);
    if (!input.open(QIODevice::ReadOnly)) {
        error(QStringLiteral("无法打开 sparse 镜像：%1").arg(input.errorString()));
        return;
    }
    QString expandError;
    const bool ok = swt::edl::SparseImage::expandToFile(input, output, &expandError);
    if (!ok) {
        error(QStringLiteral("sparse 展开失败：%1").arg(expandError));
        logError(expandError);
        return;
    }
    success(QStringLiteral("sparse 已展开到：%1").arg(QDir::toNativeSeparators(output)));
    logSuccess(QStringLiteral("展开大小：%1").arg(formatSize(QFileInfo(output).size())));
}

void MtkFlashPage::unpackSuperImage()
{
    const QString source = QFileDialog::getOpenFileName(this, QStringLiteral("选择 super.img"),
        QStandardPaths::writableLocation(QStandardPaths::DownloadLocation),
        QStringLiteral("动态分区镜像 (*.img *.bin);;所有文件 (*)"));
    if (source.isEmpty()) return;
    const QString output = deepFunctionDir(QStringLiteral("super-unpacked"));

    QStringList extracted;
    QString unpackError;
    const bool ok = kc::mtk::MtkSuperUnpacker::unpack(source, output, &extracted, &unpackError);
    if (!ok) {
        error(QStringLiteral("super 解包失败：%1").arg(unpackError));
        logError(unpackError);
        return;
    }
    success(QStringLiteral("super 已解包 %1 个逻辑分区：%2")
                .arg(extracted.size()).arg(QDir::toNativeSeparators(output)));
    logSuccess(extracted.join(QStringLiteral(", ")));
}

// ─────────────────────────────────────────────────────────────────────────────
//  写入后校验（2026-11-05 接通「写入后校验」复选框）
//
//  为什么现在才做：这个复选框是 2026-11-04 与 EDL 页对齐时加进来的，但当时只
//  写进了 QSettings、**没有任何代码读它** —— 勾上之后什么都不会发生。用户看到
//  「写入后校验」被勾着、写入也显示成功，就会认为数据已验证过，这比没有这个开关
//  更危险。这里把它接到真实行为上。
//
//  做法：写入成功后，把刚写的每个分区用已有的 readJobs 通道**回读到临时文件**，
//  再与源镜像逐字节比对。只复用现有消息通路，不新增引擎接口 —— 校验逻辑留在
//  UI 侧，差异能直接写进用户看得见的日志。
// ─────────────────────────────────────────────────────────────────────────────

QString MtkFlashPage::verifyTempDirectory()
{
    return QDir(QDir::tempPath()).absoluteFilePath(QStringLiteral("KunClient-MTK-verify"));
}

void MtkFlashPage::startWriteVerify()
{
    if (!m_verifyCheck || !m_verifyCheck->isChecked()) return;
    if (!m_connected || !m_daReady) {
        logWarning(QStringLiteral("「写入后校验」已勾选，但设备已断开 / DA 未就绪，跳过校验"));
        return;
    }

    // 校验目标 = 本轮真正被写入的那些行（含镜像路径）。写入成功后表格内容一般没变，
    // 但用户可能在这期间改了勾选，所以这里按「镜像存在的已勾选行」重新取一次快照。
    m_verifyQueue.clear();
    for (const Row& row : m_rows) {
        if (!row.enabled) continue;
        if (row.imagePath.isEmpty() || !QFileInfo::exists(row.imagePath)) continue;
        VerifyTarget target;
        target.name = row.name;
        target.imagePath = row.imagePath;
        target.addr = row.addr;
        target.size = row.size;
        target.region = row.region;
        target.storage = row.storage;
        m_verifyQueue.append(target);
    }
    if (m_verifyQueue.isEmpty()) {
        logWarning(QStringLiteral("「写入后校验」已勾选，但没有可校验的分区（镜像缺失）"));
        return;
    }

    const QString dir = verifyTempDirectory();
    QDir().mkpath(dir);

    m_verifyIndex = 0;
    m_verifyHadMismatch = false;
    m_verifyPassed = 0;
    setBusy(true);
    resetProgress();
    m_stateBanner->setText(QStringLiteral("写入完成 · 正在回读校验 %1 个分区…")
                               .arg(m_verifyQueue.size()));
    logInfo(QStringLiteral("开始写入后校验：%1 个分区（回读到临时目录后逐字节比对）")
                .arg(m_verifyQueue.size()));
    verifyOneTarget(0);
}

void MtkFlashPage::verifyOneTarget(int index)
{
    if (index < 0 || index >= m_verifyQueue.size()) {
        finishWriteVerify(!m_verifyHadMismatch,
                          m_verifyHadMismatch
                              ? QStringLiteral("校验发现问题")
                              : QStringLiteral("校验通过"));
        return;
    }

    const VerifyTarget& target = m_verifyQueue.at(index);
    const QString tempPath =
        QDir(verifyTempDirectory())
            .absoluteFilePath(QStringLiteral("verify-%1-%2.img")
                                  .arg(index)
                                  .arg(target.name));

    kc::mtk::MtkJob job;
    job.row = -1;   // 不要把「校验读回」的状态写到表格行上（会覆盖「完成」）
    job.name = target.name;
    job.filePath = tempPath;
    job.addr = target.addr;
    job.size = target.size;
    job.region = target.region;
    job.storage = target.storage;

    m_verifyIndex = index;
    m_stateBanner->setText(QStringLiteral("回读校验 %1/%2：%3")
                               .arg(index + 1)
                               .arg(m_verifyQueue.size())
                               .arg(target.name));

    // 读回走已有的 readJobs；结果由 jobsFinished 主槽按 m_verifyInFlight 分流到
    // handleVerifyJobFinished()。不用「一次性 connect」—— 那种写法要在槽里
    // disconnect 并 delete 自己所属的连接，属于自删隐患。
    m_verifyInFlight = true;
    if (!QMetaObject::invokeMethod(m_worker, "readJobs", Qt::QueuedConnection,
                                   Q_ARG(QVector<kc::mtk::MtkJob>, QVector<kc::mtk::MtkJob>{ job }))) {
        m_verifyInFlight = false;
        logError(QStringLiteral("校验 %1 失败：读回作业没能派发").arg(target.name));
        m_verifyHadMismatch = true;
        verifyOneTarget(index + 1);
    }
}

void MtkFlashPage::handleVerifyJobFinished(bool ok, const QString& message)
{
    m_verifyInFlight = false;
    if (m_verifyIndex < 0 || m_verifyIndex >= m_verifyQueue.size()) return;
    const VerifyTarget target = m_verifyQueue.at(m_verifyIndex);
    const QString tempPath =
        QDir(verifyTempDirectory())
            .absoluteFilePath(QStringLiteral("verify-%1-%2.img")
                                  .arg(m_verifyIndex)
                                  .arg(target.name));

    if (!ok) {
        logError(QStringLiteral("校验 %1 失败（回读失败）：%2").arg(target.name, message));
        m_verifyHadMismatch = true;
        QFile::remove(tempPath);
        verifyOneTarget(m_verifyIndex + 1);
        return;
    }

    QFile source(target.imagePath);
    QFile echo(tempPath);
    if (!source.open(QIODevice::ReadOnly) || !echo.open(QIODevice::ReadOnly)) {
        logError(QStringLiteral("校验 %1 失败：无法打开源镜像或回读文件").arg(target.name));
        m_verifyHadMismatch = true;
        QFile::remove(tempPath);
        verifyOneTarget(m_verifyIndex + 1);
        return;
    }
    // 只比源镜像的实际长度：分区尾部可能有历史数据，引擎写的是
    // 「镜像长度 + 补零到 512」，那部分本来就不该相等。
    const qint64 sourceLen = source.size();
    const QByteArray sourceData = source.readAll();
    const QByteArray echoData = echo.readAll();
    echo.close();
    source.close();

    qint64 diffAt = -1;
    const qint64 compareLen = qMin<qint64>(sourceLen, echoData.size());
    for (qint64 i = 0; i < compareLen; ++i) {
        if (sourceData.at(i) != echoData.at(i)) { diffAt = i; break; }
    }

    if (echoData.size() < sourceLen) {
        logError(QStringLiteral("校验 %1 失败：回读长度不足（%2 / %3 字节）")
                     .arg(target.name)
                     .arg(echoData.size())
                     .arg(sourceLen));
        m_verifyHadMismatch = true;
    } else if (diffAt >= 0) {
        logError(QStringLiteral("校验 %1 不一致：第 %2 字节起（源 0x%3 / 设备 0x%4）")
                     .arg(target.name)
                     .arg(diffAt)
                     .arg(static_cast<quint8>(sourceData.at(diffAt)), 2, 16, QLatin1Char('0'))
                     .arg(static_cast<quint8>(echoData.at(diffAt)), 2, 16, QLatin1Char('0')));
        m_verifyHadMismatch = true;
    } else {
        ++m_verifyPassed;
        logSuccess(QStringLiteral("校验 %1 通过（%2 字节逐字节一致）")
                       .arg(target.name)
                       .arg(sourceLen));
    }
    QFile::remove(tempPath);
    verifyOneTarget(m_verifyIndex + 1);
}

void MtkFlashPage::finishWriteVerify(bool ok, const QString& summary)
{
    // 清掉临时目录（尽力而为 —— 删不掉也不影响功能）。
    QDir(verifyTempDirectory()).removeRecursively();

    m_verifyQueue.clear();
    m_verifyIndex = 0;
    setBusy(false);
    resetProgress();

    if (ok) {
        m_stateBanner->setText(QStringLiteral("写入完成 · 校验通过（%1 个分区）")
                                   .arg(m_verifyPassed));
        success(QStringLiteral("写入后校验通过：%1 个分区全部一致").arg(m_verifyPassed));
        logSuccess(QStringLiteral("写入后校验通过：%1 个分区逐字节一致").arg(m_verifyPassed));
    } else {
        m_stateBanner->setText(QStringLiteral("写入完成 · 校验发现问题，请检查上方日志"));
        error(QStringLiteral("写入后校验发现问题：%1").arg(summary));
        logError(QStringLiteral("写入后校验未通过 —— 请把上方日志里标红的行发出来；"
                                "数据可能没有真正落盘"));
    }
    m_verifyHadMismatch = false;
    updateActionButtons();

    // 校验结束后才处理「自动重启」—— 重启会断开会话，必须等校验做完。
    // 只在全部通过时才自动重启：校验发现问题说明数据可能没落盘，让用户先看日志。
    if (ok && m_autoRebootCheck && m_autoRebootCheck->isChecked() && m_connected) {
        logInfo(QStringLiteral("已勾选「自动重启」：校验通过后让设备重启回系统。"));
        QTimer::singleShot(300, this, [this] {
            if (m_connected && !m_busy) rebootToSystem();
        });
    }
}

void MtkFlashPage::rebootToSystem()
{
    if (m_busy) return;
    if (!ensureLicensed(QStringLiteral("mtk.reboot"))) return;
    if (!m_connected) {
        error(QStringLiteral("请先连接设备"));
        return;
    }
    if (!confirmGuard(QStringLiteral("重启到系统"),
                      QStringLiteral("让设备退出 DA 并重启回系统？\n\n"
                                     "正在刷写时不要重启。"))) {
        return;
    }
    ensureWorker();
    // 🔴 不能在发命令的同一刻就把自己标成「未连接」：SHUTDOWN 可能失败
    //    （DA 已经不响应、设备被拔掉），那样界面会谎报成功，而会话其实还
    //    挂在端口上。这里保持 busy，由 worker 的日志 + 后续探测决定真实状态。
    setBusy(true);
    logInfo(QStringLiteral("发送重启命令…"));
    if (!QMetaObject::invokeMethod(m_worker, "shutdownDevice", Qt::QueuedConnection)) {
        setBusy(false);
        const QString text = QStringLiteral("内部错误：重启命令没能派发（引擎接口不匹配）");
        error(text);
        logError(text);
        m_stateBanner->setText(text);
        return;
    }
    m_stateBanner->setText(QStringLiteral("正在发送重启命令…"));

    // SHUTDOWN 之后设备必然不在 DA 上，会话只有一条路：整体释放。
    // 给命令一点时间飞出去再关会话，避免把正在收尾的帧打断。
    QPointer<MtkFlashPage> guard(this);
    QTimer::singleShot(1200, this, [this, guard] {
        if (!guard) return;
        disconnectDevice();
        m_stateBanner->setText(QStringLiteral("已发送重启命令，设备将退出 DA"));
        success(QStringLiteral("已发送重启命令"));
    });
}

// ─────────────────────────────────────────────────────────────────────────────
//  表格交互
// ─────────────────────────────────────────────────────────────────────────────
void MtkFlashPage::setAllChecks(bool checked)
{
    // 🔴 只作用于**当前可见**的行：搜索过滤后「全选」把被隐藏的分区也勾上，
    //    用户看不见的会被一起写 / 擦（旧审计缺陷 ⑤）。
    // 🔴 关键：判据是 `filtered`，不是 `targets.isEmpty()`。原来写成
    //    `targets.isEmpty() ? 全表 : 可见行` —— 当过滤词一个都匹配不上时
    //    可见集为空，于是走进「全表」分支，把**所有隐藏行**全勾上，
    //    紧接着点擦除就是整盘清零（审计 2026-11-03 P1-3）。
    const bool filtered = m_filterEdit && !m_filterEdit->text().trimmed().isEmpty();

    QVector<int> targets;
    if (filtered) {
        targets = visibleRows();
        if (targets.isEmpty()) {
            // 过滤态下一个可见行都没有 = 什么都不该动。
            logWarning(QStringLiteral("当前筛选没有任何匹配分区，未改动勾选"));
            return;
        }
    }

    m_updatingTable = true;
    if (!filtered) {
        for (Row& row : m_rows) row.enabled = checked;
        for (int i = 0; i < m_table->rowCount(); ++i) {
            if (QTableWidgetItem* item = m_table->item(i, kColCheck)) {
                item->setCheckState(checked ? Qt::Checked : Qt::Unchecked);
            }
        }
    } else {
        for (int index : targets) {
            if (index < 0 || index >= m_rows.size()) continue;
            m_rows[index].enabled = checked;
            if (QTableWidgetItem* item = m_table->item(index, kColCheck)) {
                item->setCheckState(checked ? Qt::Checked : Qt::Unchecked);
            }
        }
    }
    m_updatingTable = false;
    updateCheckSummary();
    updateActionButtons();
}

void MtkFlashPage::applyFilter(const QString& text)
{
    // 两重筛选：来源下拉（按数据源分组）+ 搜索框（按分区名）。
    // 两者是 AND 关系：先在「LUN1」里找 boot，而不是在所有 LUN 里找。
    const QString sourceKey = m_sourceCombo ? m_sourceCombo->currentData().toString() : QString();
    for (int tableRow = 0; tableRow < m_table->rowCount(); ++tableRow) {
        bool match = true;
        if (!sourceKey.isEmpty()) {
            const bool sameSource =
                tableRow < m_rows.size() && m_rows.at(tableRow).sourceKey == sourceKey;
            if (!sameSource) match = false;
        }
        if (match && !text.isEmpty()) {
            QTableWidgetItem* nameItem = m_table->item(tableRow, kColName);
            match = nameItem && nameItem->text().contains(text, Qt::CaseInsensitive);
        }
        m_table->setRowHidden(tableRow, !match);
    }
}

// ─────────────────────────────────────────────────────────────────────────────
//  状态 / 按钮
// ─────────────────────────────────────────────────────────────────────────────
void MtkFlashPage::contributeHeaderActions(QHBoxLayout* actions)
{
    // 页头已按用户反馈整体删除（MainShell::refreshPageHeader 是空实现，
    // 页头主操作按钮链随之空转），「写入」已归位回左卡动作行（buildLeftCard）。
    // 保留空实现维持 BasePage 契约；不要在这里再创建第二个「写入」。
    Q_UNUSED(actions);
}

void MtkFlashPage::setBusy(bool busy)
{
    m_busy = busy;
    for (QPushButton* button : m_busyButtons) {
        if (button) button->setEnabled(!busy);
    }
    m_stopButton->setEnabled(busy);
    updateActionButtons();
}

void MtkFlashPage::updateActionButtons()
{
    if (!m_table) return;
    const bool hasRows = !m_rows.isEmpty();
    const bool checked = !checkedRows().isEmpty();
    const bool canOperate = m_connected && m_daReady && !m_busy;

    m_connectButton->setEnabled(!m_busy && !m_connected);
    m_disconnectButton->setEnabled(!m_busy && m_connected);
    // 读分区表：BROM + DA 都在就能读（不需要 scatter）
    m_readGptButton->setEnabled(canOperate);
    // 批量读：只有 2 个以上 LUN 的存储才有意义（eMMC 8 / UFS 6）
    m_readAllLunsButton->setEnabled(canOperate && lunCountFor(selectedStorage()) > 1);
    // DA 引导：连上 BROM 且选了 DA 文件、且还没就绪
    m_daBootButton->setEnabled(!m_busy && m_connected && !m_daPath.isEmpty() && !m_daReady);
    // 🔴 「重新解析」曾经创建时 setEnabled(false) 之后**再没人打开过**，
    //    永远是个死按钮（审计 P2-13）。它只依赖「有 scatter 路径」。
    m_reparseButton->setEnabled(!m_busy && !m_scatterPath.isEmpty());
    m_selectAllButton->setEnabled(!m_busy && hasRows);
    m_selectNoneButton->setEnabled(!m_busy && hasRows);
    m_readbackButton->setEnabled(canOperate && checked);
    if (m_downloadButton) m_downloadButton->setEnabled(canOperate && checked);
    m_eraseButton->setEnabled(canOperate && checked);
    m_rebootButton->setEnabled(!m_busy && m_connected);
    m_stopButton->setEnabled(m_busy);

    // 右卡「存储类型 / LUN 数」跟着下拉走（2026-11-04 新增的两格）。
    if (m_infoStorageTypeValue)
        m_infoStorageTypeValue->setText(
            selectedStorage() == kc::mtk::StorageType::Ufs ? QStringLiteral("UFS")
                                                           : QStringLiteral("eMMC"));
    if (m_infoLunCountValue)
        m_infoLunCountValue->setText(QString::number(lunCountFor(selectedStorage())));

    if (m_busy) return;
    if (!m_connected) {
        m_stateBanner->setText(QStringLiteral("连接设备后即可开始操作"));
    } else if (!m_daReady) {
        m_stateBanner->setText(QStringLiteral("BROM 已连接 · 引导 DA 后即可读分区表 / 读写"));
    } else if (m_rows.isEmpty()) {
        m_stateBanner->setText(QStringLiteral("DA 已就绪 · 点「读分区表」/「读全部 LUN」，或载入 scatter"));
    } else if (!checked) {
        m_stateBanner->setText(QStringLiteral("就绪 · 勾选分区后可以读回 / 写入 / 擦除"));
    } else {
        m_stateBanner->setText(QStringLiteral("就绪"));
    }
}

void MtkFlashPage::setProgress(qint64 done, qint64 total)
{
    if (total <= 0) return;

    // 🔴 引擎的 progressChanged(done, total) 是**按单个分区**报的
    //    （MtkWorker 对每个 job 调一次 report(pos, total)），而「总体进度」
    //    要的是整批。旧写法直接拿 per-partition 的 done 去除整批字节数，
    //    于是总体条永远停在 1/N 附近不动（审计 P1-11）。
    //    这里维护两个量：本分区内已完成的字节（用于当前任务条），
    //    以及「此前已完成分区的字节累加」（用于总体条）。
    if (total != m_progressPartitionTotal) {
        // 换分区了：把上一个分区的总长度记进「整批已完成」。
        if (m_progressPartitionTotal > 0) {
            m_taskDoneBytes += static_cast<quint64>(m_progressPartitionTotal);
        }
        m_progressPartitionTotal = total;
    }

    const quint64 partitionDone = static_cast<quint64>(qBound<qint64>(0, done, total));
    const double percent = double(partitionDone) * 100.0 / double(total);
    m_taskProgressBar->setValue(qBound(0, int(percent * 10.0), 1000));
    m_taskProgressText->setText(QStringLiteral("当前任务  %1%").arg(percent, 0, 'f', 1));

    const quint64 overallDone = m_taskDoneBytes + partitionDone;
    if (m_taskTotalBytes > 0) {
        const double overall =
            qMin(100.0, double(overallDone) * 100.0 / double(m_taskTotalBytes));
        m_totalProgressBar->setValue(qBound(0, int(overall * 10.0), 1000));
        m_totalProgressText->setText(QStringLiteral("总体进度  %1%").arg(overall, 0, 'f', 1));
    }

    // 速率：按真实时间算（包长每台机都不同，用「块数」算不出来）。
    const qint64 now = QDateTime::currentMSecsSinceEpoch();
    if (m_speedLastMs == 0) {
        m_speedLastMs = now;
        m_speedLastDone = static_cast<qint64>(overallDone);
    } else if (now - m_speedLastMs >= 200) {
        const double seconds = double(now - m_speedLastMs) / 1000.0;
        const double bytes = double(overallDone) - double(m_speedLastDone);
        if (seconds > 0 && bytes > 0) {
            m_speedText->setText(QStringLiteral("速率  %1 MB/s")
                                     .arg(bytes / seconds / 1024.0 / 1024.0, 0, 'f', 2));
        }
        m_speedLastDone = static_cast<qint64>(overallDone);
        m_speedLastMs = now;
    }

    ShellStatus::report(std::nullopt, std::nullopt, std::nullopt, std::nullopt, std::nullopt,
                        percent);
}

void MtkFlashPage::resetProgress()
{
    m_taskProgressBar->setValue(0);
    m_totalProgressBar->setValue(0);
    m_taskProgressText->setText(QStringLiteral("当前任务  0.0%"));
    m_totalProgressText->setText(QStringLiteral("总体进度  0.0%"));
    m_speedText->setText(QStringLiteral("速率  -"));
    m_speedLastMs = 0;
    m_speedLastDone = 0;
    m_taskDoneBytes = 0;
    m_progressPartitionTotal = -1;
}

} // namespace kc::ui
