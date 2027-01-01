#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  MtkFlashPage — MTK（联发科）刷写页（导航名 "MTK"，挂在「刷机」组）
//
//  2026-11-03 重做：界面结构对齐 Qualcomm / EDL 页（左「配置 + 分区表」卡、
//  右「操作日志 + 设备信息 + 进度」卡、QSplitter 分栏、读数上报外壳状态栏），
//  同时修掉让「自由读写」根本走不通的一串缺陷。
//
//  🔴 旧版致命缺陷（本次修复的核心，逐条对照旧实现）：
//   ① 连上设备后忙碌态永远不复位：`connectDevice()` 先 `m_busy.fetchAndAddAcquire(1)`，
//      而**成功路径没有任何一处** `fetchAndSubRelease(1)`（只有失败分支减了）。
//      于是 `downloadSelected()/readbackSelected()/eraseSelected()` 开头的
//      `if (m_busy != 0) error("有操作正在进行中")` 恒成立 ——
//      **连上设备之后，下载 / 读回 / 擦除全部变成「点了没反应」**。
//      这就是用户说的「MTK 无法自由读写」的根因。同一处 `setBusy(true)` 还把
//      所有按钮永久置灰。
//   ② 全程没有「读设备分区表」的能力，只有 scatter 一条数据源：没有 scatter
//      就看不到任何分区，也就无从选择性读回 / 写入 —— 等于不能自由读写。
//   ③ DA 只在「连接设备」那一刻顺带引导；DA 文件为空时引擎不回调 daResult
//      （MtkWorker::openAndBoot 在 m_daPath 为空时直接 return），UI 既不知道
//      成功也不知道失败，永远停在忙碌态；连接后再补选 DA 也没有入口触发引导。
//   ④ 表格勾选态与数据模型（`part.enabled`）不同步：用户勾的只写在表格项上，
//      任何一次 refreshTable() 就把勾选清回 scatter 的 is_download。
//   ⑤ 搜索过滤只隐藏行，但「全选」和下载仍按全表遍历 —— 被过滤掉、用户看不见
//      的分区照样会被写 / 擦。
//   ⑥ 扫描设备走 QThreadPool 且回调里捕获裸 this，页面先析构 = 野指针。
//   ⑦ 断开连接不复位忙碌态，断开后再也点不动任何按钮。
//
//  能力边界（与引擎同口径）：
//   · BROM 握手 / HW code / DA 引导 / XFlash 读·写·擦 —— 已实现；
//   · 分区表：scatter（经典 .txt / v6 XML）或**从设备按 LUN 读 GPT**；
//   · 读回 / 写入 / 擦除：走 DA 的 READ_DATA / WRITE_DATA / FORMAT；
//   · 重启到系统：走 DA 的 SHUTDOWN；
//   · RPMB / efuse / SLA 签名握手 —— 仍未提供（SLA 只在引导时告警）。
//
//  线程模型：一个长驻 QThread 持有已引导会话（DA 引导几分钟，绝不每分区重做），
//  UI 只投递作业、取消走原子标志。所有异步回调都经 QPointer 守卫。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/mtk/MtkBackup.h"
#include "kc/mtk/MtkFirmware.h"
#include "kc/mtk/MtkTypes.h"
#include "ui/pages/BasePage.h"

#include <QByteArray>
#include <QHash>
#include <QPointer>
#include <QVector>

#include <memory>

class QCheckBox;
class QComboBox;
class QEvent;
class QLabel;
class QLineEdit;
class QProgressBar;
class QPushButton;
class QResizeEvent;
class QTableWidget;
class QThread;

namespace kc::mtk {
class MtkWorker;
}

namespace kc::ui {

class NotificationBar;

/// 探针专用：合成一段能被 GptParser 解析的 GPT 字节（LBA0 + 分区项表）。
/// 每个 LUN 给一组不同名字的分区，方便在多 LUN 合并的截图里一眼分辨来源。
/// 🔴 只被 `--mtk-fake-gpt` 用，不进任何生产路径。
QByteArray makeProbeGpt(quint32 lun);

class MtkFlashPage : public BasePage {
    Q_OBJECT

public:
    explicit MtkFlashPage(QWidget* parent = nullptr);
    ~MtkFlashPage() override;

    void onActivated() override;

    /// 页头已按用户反馈整体删除（MainShell::refreshPageHeader 为空实现），
    /// 主操作「写入」归位回左卡动作行（buildLeftCard）。此处保留空实现维持
    /// BasePage 契约，勿复生页头挂点 —— 再开一个创建 写入 的地方就会两处并存。
    void contributeHeaderActions(QHBoxLayout* actions) override;

    /// 探针 / 自动化：直接加载一个 scatter 文件（等价于「浏览…」选中它）。
    /// 内部已切 UI 线程（探针可能在跳页后立刻调用）。
    void loadScatterFile(const QString& path);

    /// 探针 / 自动化：直接设定 DA 文件路径。
    void setDaFile(const QString& path);

    /// 探针 / 自动化：注入一段**合成的 GPT 字节**，走和真机读回完全相同的
    /// 解析 + 合并路径（`applyGptData`）。用来在没有 MTK 真机的机器上取到
    /// 「多 LUN 合并 / 来源列 / 来源筛选」的效果图与结构断言。
    /// @param lun        目标 LUN（决定 region 与来源分组）
    /// @param sectorSize 扇区大小（512 / 4096）
    /// @param data       从 LBA0 起的原始字节（至少 covering GPT 头 + 分区项表）
    void injectGptForProbe(quint32 lun, quint32 sectorSize, const QByteArray& data,
                           quint32 storageType);

private:
    // ── 表格行（scatter 与「设备 GPT」两种数据源统一成这一种）─────────────
    struct Row {
        QString name;
        quint64 addr = 0;        ///< 目标内的字节偏移（scatter 的 physical_start_addr / GPT 的 firstLba×扇区）
        quint64 size = 0;        ///< 分区容量（字节）
        QString region;          ///< EMMC_USER / UFS_LU0 …（决定 DA 的 storage + parttype）
        kc::mtk::StorageType storage = kc::mtk::StorageType::None;
        QString imagePath;       ///< 写入用的镜像；空 = 还没指定
        bool fromDevice = false; ///< true = 来自设备 GPT（没有 scatter）
        bool isDownload = true;  ///< scatter 是否标记为参与下载（GPT 行恒 true）
        bool guarded = false;    ///< 保护分区（写入 / 擦除要二次确认）
        bool enabled = false;    ///< 勾选态（唯一真相源；表格只是显示）
        /// 来源键。GPT 行 = "gpt:<LUN>"，scatter 行 = "scatter"。
        /// 有了它才能「按 LUN 分组合并」：重新读某个 LUN 时只替换那一组，
        /// 不把别的 LUN 的表一起冲掉（UFS 通常 6 个 LUN，一个个读是常态）。
        QString sourceKey;
        /// 表格「来源」列显示的短标签（"LUN0" / "LUN1" / "scatter"）。
        QString sourceShort;
    };

    /// 一个数据源（某个 LUN 的 GPT，或 scatter 文件）。
    struct SourceEntry {
        QString key;
        QString shortLabel;   ///< "LUN0" / "scatter"
        QString fullLabel;    ///< "LUN 0 · UFS · 4096B 扇区" / "scatter.txt"
    };

    // ── UI 构建 ──────────────────────────────────────────────────────────
    void buildUi();
    QWidget* buildLeftCard();
    QWidget* buildRightCard();
    QWidget* makeInfoCell(const QString& title, QLabel** value);
    void applyHeaderLayout();
    void refreshTable();
    void updateRow(int index);
    void updateCheckSummary();

    // ── 分区表数据源 ─────────────────────────────────────────────────────
    void pickScatterFile();
    void reparseScatter();
    void autoMatchImages();                 ///< 按文件名在镜像目录 / scatter 目录里补齐
    void pickImageFor(int tableRow);        ///< 双击「镜像」列手工指定
    void readDeviceGpt();                   ///< 按 LUN 从设备读 GPT 并合并进表
    void readAllLuns();                     ///< 依次读该存储类型的全部 LUN
    void applyGptData(quint32 lun, quint32 sectorSize, const QByteArray& data,
                      const QString& message);
    /// 读下一个待读 LUN（readAllLuns 的接力棒）；没有剩余则收尾。
    void readNextLunInQueue();
    void clearRows(const QString& reason);
    /// 只丢掉某个数据源的行（key 见 Row::sourceKey）。
    void dropSource(const QString& key);
    /// 删掉已经没有任何行的数据源条目。
    void pruneSources();
    /// 按 m_sources 重建「来源」筛选下拉。
    void rebuildSourceCombo();

    // ── MTK9400-Pro 深度功能（2026-11-27 移植）───────────────────────────
    // 全部从「高级功能 ▾」入口触发；纯文件操作在当前线程，设备操作走 worker。
    void openFirmwarePackage();                    ///< scatter / ZIP / OFP / payload → 分区表
    void backupGpt();                              ///< 保存主 GPT + 重建的备份 GPT
    void verifyGptBackup();                        ///< 校验 pgpt/sgpt + gpt.json
    void restoreGptBackup();                       ///< 把备份的 pgpt/sgpt 写回设备
    void rebuildGptFromScatter();                  ///< 由 scatter 生成 GPT 并写回
    void deepBackupSelected();                     ///< 读回勾选分区 + 生成清单
    void finalizeDeepBackup(const QString& directory);
    void deepRestore();                            ///< 校验清单 + 按分组恢复
    void customAddressJob(const QString& action);  ///< ro / wo / e（addr,size 手工输入）
    void expandSparseImage();                      ///< sparse → raw（内置 simg2img）
    void unpackSuperImage();                       ///< super.img → 逻辑分区（内置 lpunpack）

    // ── DA ─────────────────────────────────────────────────────────────
    void pickDaFile();
    void bootDaNow();
    /// scatter / 设备 GPT 里 PRELOADER 分区的镜像路径（部分平台引导 DA 时要它提供 DRAM 参数）。
    QString preloaderPath() const;

    // ── 设备流程（worker 线程）───────────────────────────────────────────
    void ensureWorker();
    void stopWorker();
    void scanDevicesOnly();
    void connectDevice();
    void disconnectDevice();

    // ── 传输流程（worker 线程）───────────────────────────────────────────
    void downloadSelected();
    void readbackSelected();
    void eraseSelected();
    void rebootToSystem();
    bool confirmProtected(const QVector<int>& rows, const QString& verb);
    bool confirmGuard(const QString& title, const QString& text);
    /// 功能闸门：统一模块名「MTK 刷写」，action 用稳定英文键。
    /// 无网络、线程安全的本地判断；绝不在这里弹窗/发请求。
    bool ensureLicensed(const QString& action);

    // ── 写入后校验（2026-11-05 接通）──────────────────────────────────────
    /// 「写入后校验」复选框此前只写 QSettings、**没有任何代码读它** —— 用户勾了
    /// 以为在验，实际什么都没发生（典型的死开关）。现在接通：
    /// 写入成功后，若勾选了该开关，就把刚写的分区逐块读回内存、与源镜像逐字节
    /// 比对，并把「一致 / 第几个字节不一致」写进日志。
    ///
    /// 为什么不做成 worker 侧的「写+读+比」单趟作业：那要改 MtkWorker 的作业协议
    /// 与引擎接口，收益只是省一次调度；而这里的读回复用的是已有的 readJobs 路径，
    /// 逻辑在 UI 侧一目了然，也便于把差异直接落进日志。
    struct VerifyTarget {
        QString name;
        QString imagePath;  ///< 源镜像
        quint64 addr = 0;
        quint64 size = 0;
        QString region;
        kc::mtk::StorageType storage = kc::mtk::StorageType::None;
    };
    /// 写入成功后触发一次回读校验（未勾选 / 无目标时直接返回）。
    void startWriteVerify();
    /// readJobs 回来的临时文件与源镜像比对（一次一个分区）。
    void verifyOneTarget(int index);
    /// 校验链路专用的 jobsFinished 处理器（主槽按 m_verifyInFlight 分流过来）。
    void handleVerifyJobFinished(bool ok, const QString& message);
    /// 收尾：全部验完 / 中途失败时复位状态。
    void finishWriteVerify(bool ok, const QString& summary);
    /// 校验用的临时目录（`%TEMP%/KunClient-MTK-verify`，用完即删）。
    static QString verifyTempDirectory();

    // ── 表格交互 ─────────────────────────────────────────────────────────
    void setAllChecks(bool checked);
    void applyFilter(const QString& text);
    QVector<int> checkedRows() const;
    QVector<int> visibleRows() const;
    /// 勾选行里**当前被搜索过滤隐藏**的那些分区名（确认框要据此提示）。
    QStringList hiddenCheckedNames(const QVector<int>& rows) const;

    // ── 状态 / 按钮 ──────────────────────────────────────────────────────
    void setBusy(bool busy);
    void updateActionButtons();
    void applyDeviceReading(const QString& stage, const QString& comPort, uint16_t hwCode);
    void setProgress(qint64 done, qint64 total);
    void resetProgress();

    QString formatSize(qint64 bytes) const;
    QString formatAddr(quint64 addr) const;
    QString regionForLun(kc::mtk::StorageType storage, quint32 lun) const;
    kc::mtk::StorageType selectedStorage() const;
    QString readbackDirectory() const;
    bool rowsAreDeviceGpt() const;

    // ── 读回目录读数（右卡信息格）────────────────────────────────────────
    /// 唯一出口：全路径存 m_infoReadbackFullText，显示按可用宽 ElideMiddle 收口，
    /// 悬停 tooltip 给完整路径（路径没有空格可断行，wordWrap 会把它折成乱码样）。
    void setInfoReadbackPath(const QString& path);
    void updateInfoReadbackElide();
    void resizeEvent(QResizeEvent* event) override;
    bool eventFilter(QObject* watched, QEvent* event) override;

    NotificationBar* m_notify = nullptr;

    // 左卡：页签条（LUN / 高级功能下拉）
    QComboBox* m_lunCombo = nullptr;
    QComboBox* m_storageCombo = nullptr;
    /// 页签条右侧的「高级功能 ▾」下拉（2026-11-04 与 EDL 页对齐）：
    /// 读分区表 / 读全部 LUN / 存储类型 / 引导 DA 都收进这里。
    QComboBox* m_advancedCombo = nullptr;
    QPushButton* m_readGptButton = nullptr;
    QPushButton* m_readAllLunsButton = nullptr;

    // 左卡：设备读数行
    QLabel* m_deviceValue = nullptr;
    QLabel* m_chipValue = nullptr;
    QLabel* m_hwCodeValue = nullptr;
    // 注：原来的「存储:」读数标签已去掉（2026-11-04）—— 与同一行右侧的
    //     「存储 ▾」下拉语义重复，EDL 页那边也是下拉而非读数。
    QPushButton* m_connectButton = nullptr;
    QPushButton* m_disconnectButton = nullptr;

    // 左卡：scatter 行
    QLineEdit* m_scatterEdit = nullptr;
    QPushButton* m_browseButton = nullptr;
    QPushButton* m_reparseButton = nullptr;

    // 左卡：DA 行
    QLineEdit* m_daEdit = nullptr;
    QPushButton* m_daBrowseButton = nullptr;
    QPushButton* m_daBootButton = nullptr;

    // 左卡：镜像目录 + 表格 + 动作
    QLineEdit* m_imageDirEdit = nullptr;
    QPushButton* m_imageDirButton = nullptr;
    QTableWidget* m_table = nullptr;
    QLabel* m_checkedCountLabel = nullptr;
    /// 数据源筛选下拉：「全部来源 / LUN0 / LUN1 / … / scatter」。
    /// 多 LUN 合并之后，一张表里会同时有几百个分区，按来源收窄是必需的。
    QComboBox* m_sourceCombo = nullptr;
    /// 写入（主操作，左卡动作行的 Primary）。页头删除后归位于此；
    /// QPointer 是因为本页其余按钮都是裸指针成员，保持一致的收口方式。
    QPointer<QPushButton> m_downloadButton;
    QPushButton* m_readbackButton = nullptr;
    QPushButton* m_eraseButton = nullptr;
    QPushButton* m_selectAllButton = nullptr;
    QPushButton* m_selectNoneButton = nullptr;
    QLineEdit* m_filterEdit = nullptr;
    /// 选项行（2026-11-04 与 EDL 页对齐补上）。
    QCheckBox* m_autoRebootCheck = nullptr;
    QCheckBox* m_protectPartitionsCheck = nullptr;
    QCheckBox* m_verifyCheck = nullptr;
    /// 「XML DA（实验性）」—— 走文本 DA（MTK_DA_v6）引导而不是 XFlash（二进制 DA）。
    /// 整条路径没有真机验证过，默认关闭；失败后设备必须重新拔插回 BROM。
    QCheckBox* m_experimentalXmlDaCheck = nullptr;

    // ── 写入后校验的运行态（2026-11-05）──────────────────────────────────
    /// 本轮刚派发的是「写入」作业吗？—— `jobsFinished` 是读 / 写 / 擦共用的，
    /// 要在这里区分才知道该不该接着做写入后校验。派发前置位，收尾时清。
    bool m_lastJobWasWrite = false;
    /// 校验链路正在用 jobsFinished 通道吗？
    /// 🔴 为什么用成员标志而不是「一次性 connect」：后者要在槽函数里 disconnect
    ///    并 delete 自己所属的 Connection，连接被销毁的瞬间槽还在执行栈上，
    ///    属于典型的自删隐患。这里改成主槽先看标志再分流，简单且没有生命周期问题。
    bool m_verifyInFlight = false;
    /// 待校验的目标（写入成功后按当前勾选快照一次，避免校验过程中表格被改）。
    QVector<VerifyTarget> m_verifyQueue;
    /// 正在验第几个（m_verifyQueue 的下标）；>= size 表示已全部验完。
    int m_verifyIndex = 0;
    /// 本轮校验是否已发现不一致（只要有一个分区不一致，整轮记为失败）。
    bool m_verifyHadMismatch = false;
    /// 本轮校验有多少分区已验证通过。
    int m_verifyPassed = 0;

    // 右卡：设备信息 / 状态条 / 进度
    QLabel* m_infoPortValue = nullptr;
    QLabel* m_infoPartCountValue = nullptr;
    QLabel* m_infoDaValue = nullptr;
    QLabel* m_infoSourceValue = nullptr;
    QLabel* m_infoReadbackValue = nullptr;
    /// 右卡设备信息的补充两项（与 EDL 的 3 列 × 4 行网格对齐用）。
    QLabel* m_infoStorageTypeValue = nullptr;
    QLabel* m_infoLunCountValue = nullptr;
    QLabel* m_stateBanner = nullptr;
    QProgressBar* m_taskProgressBar = nullptr;
    QLabel* m_taskProgressText = nullptr;
    QProgressBar* m_totalProgressBar = nullptr;
    QLabel* m_totalProgressText = nullptr;
    QLabel* m_speedText = nullptr;
    QPushButton* m_rebootButton = nullptr;
    QPushButton* m_stopButton = nullptr;

    /// 忙碌时统一禁用的动作按钮
    QVector<QPushButton*> m_busyButtons;

    // ── 状态 ────────────────────────────────────────────────────────────
    QVector<Row> m_rows;
    /// 已载入的数据源（决定「来源」筛选项，也决定合并时按什么顺序排）。
    QVector<SourceEntry> m_sources;
    /// readAllLuns 的待读队列（空 = 不在批量读）。
    QVector<quint32> m_lunQueue;
    bool m_batchReadingLuns = false;
    int m_batchLunTotal = 0;
    int m_batchLunDone = 0;
    QString m_scatterPath;
    QString m_daPath;
    QString m_imageDir;

    // ── 深度功能运行态 ───────────────────────────────────────────────────
    /// 已载入的固件包（持有 sparse 展开 / payload 解包用的临时目录）。
    std::shared_ptr<kc::mtk::FirmwarePackage> m_firmwarePackage;
    /// 每个 LUN 最近一次读回的 1 MiB GPT 原始块（备份 GPT 从这里重建）。
    QHash<quint32, QByteArray> m_gptRawByLun;
    /// 深度备份：读回作业完成后要落清单的目录 / 分区几何。
    QString m_pendingBackupDir;
    QVector<kc::mtk::BackupPartitionInput> m_pendingBackupParts;
    kc::mtk::BackupTarget m_pendingBackupTarget;
    QString m_connectedComPort;
    QString m_deviceStageName;
    QString m_daVersion;
    quint32 m_currentLun = 0;
    quint32 m_gptSectorSize = 512;
    uint16_t m_hwCode = 0;
    bool m_daReady = false;
    bool m_connected = false;
    bool m_busy = false;
    /// 表格正在被程序改写（refreshTable / 批量勾选）时置 true ——
    /// itemChanged 里靠它区分「用户点的」和「我们自己写的」，否则会递归。
    bool m_updatingTable = false;
    qint64 m_speedLastDone = 0;
    qint64 m_speedLastMs = 0;
    // 任务总量（进度条另一侧显示「已完成/总量」时用）
    quint64 m_taskTotalBytes = 0;
    quint64 m_taskDoneBytes = 0;
    /// 当前正在传的那个分区的总长（引擎按分区报进度，换分区时把它累加进 m_taskDoneBytes）
    qint64 m_progressPartitionTotal = -1;
    /// 读回目录的完整路径（elide 前的真值；空 = 尚未设置）
    QString m_infoReadbackFullText;

    QThread* m_workerThread = nullptr;
    kc::mtk::MtkWorker* m_worker = nullptr;
};

} // namespace kc::ui
